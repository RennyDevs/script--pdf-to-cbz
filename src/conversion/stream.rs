//! Streaming de páginas con cola acotada y backpressure.
//!
//! En lugar de acumular todos los JPEG de un PDF en memoria antes de escribir
//! el CBZ, las páginas se renderizan concurrentemente y se entregan a un
//! único escritor en el orden original:
//!
//! 1. un productor (el pool de renderizado compartido) renderiza páginas en
//!    paralelo y codifica cada una a JPEG;
//! 2. cada resultado se envía a una cola `mpsc`;
//! 3. un consumidor (el hilo que llama) reordena los resultados y escribe las
//!    entradas una a una, preservando el orden de páginas aunque se completen
//!    fuera de orden;
//! 4. una ventana deslizante ([`PageWindow`]) limita cuántas páginas pueden
//!    estar "en vuelo" a la vez (renderizándose, en la cola o esperando su
//!    turno de escritura): como máximo [`page_capacity`] páginas por PDF.
//!
//! Con esto la memoria del pipeline no crece linealmente con el número total
//! de páginas: queda acotada por `capacidad × tamaño de página`.
//!
//! ## Errores
//!
//! El error de renderizado o de escritura de una página se propaga como error
//! de todo el PDF. Cuando el consumidor encuentra un error, marca la ventana
//! como abortada (para que los productores bloqueados despierten y no se
//! cuelguen), drena la cola hasta que el productor termine y devuelve el
//! error intacto.
//!
//! ## Métricas
//!
//! El módulo contabiliza los bytes de JPEG en vuelo (enviados pero aún no
//! escritos) con un pico máximo observable. Las pruebas de rendimiento
//! (`tests/performance.rs`) las registran en `perf.log` como aproximación de
//! la memoria máxima del pipeline.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};
use rayon::ThreadPool;

use crate::config::ConversionSettings;
use crate::conversion::pdf::{open_pdf, render_page};
use crate::error::{AppError, ErrorKind, Result};

/// Mensaje que un productor envía al consumidor: el índice de página (para
/// reordenar) y el resultado de renderizarla (nombre de entrada + JPEG).
struct PageMessage {
    index: usize,
    result: Result<(String, Vec<u8>)>,
}

/// Ventana deslizante que acota cuántas páginas pueden estar en vuelo.
///
/// La página `i` solo puede empezar a renderizarse cuando
/// `i < written + capacity`, es decir, cuando caben como mucho `capacity`
/// páginas a partir de las ya escritas. Como el consumidor avanza `written`
/// al escribir cada entrada (en orden), el número de páginas simultáneamente
/// renderizándose, encoladas o esperando escritura nunca supera `capacity`: la
/// memoria queda acotada sin depender del total de páginas.
///
/// `abort` desbloquea a todos los productores en espera: se usa cuando el
/// consumidor encontró un error y ya no va a escribir más entradas, para que
/// los productores no queden bloqueados para siempre.
struct PageWindow {
    state: Mutex<WindowState>,
    cond: Condvar,
}

#[derive(Debug)]
struct WindowState {
    /// Entradas ya escritas (o descartadas tras un error) por el consumidor.
    written: usize,
    /// Páginas máximas en vuelo.
    capacity: usize,
    /// El consumidor abortó (error): los productores deben desistir.
    aborted: bool,
}

impl PageWindow {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(WindowState {
                written: 0,
                capacity,
                aborted: false,
            }),
            cond: Condvar::new(),
        }
    }

    /// Bloquea hasta que la ventana admite la página `index`.
    ///
    /// Tras un `abort` devuelve de inmediato (el productor debe comprobar
    /// [`PageWindow::is_aborted`] y desistir de renderizar).
    fn wait_for_slot(&self, index: usize) {
        // Un mutex envenenado no debe colgar el pipeline: se continúa con el
        // estado tal cual (`advance` y `abort` reavivan la ventana).
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.aborted && index >= state.written + state.capacity {
            state = self.cond.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// El consumidor procesó la entrada siguiente: abre la ventana un hueco.
    fn advance(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.written += 1;
        drop(state);
        self.cond.notify_all();
    }

    /// Marca la ventana como abortada y despierta a todos los productores.
    fn abort(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.aborted = true;
        drop(state);
        self.cond.notify_all();
    }

    fn is_aborted(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).aborted
    }
}

/// Deriva del número de workers cuántas páginas puede retener un PDF en
/// vuelo (límite configurable o derivado de workers).
///
/// Se usa el doble de workers para solapar renderizado y escritura, con un
/// techo de 32 páginas para acotar la memoria en documentos con páginas muy
/// grandes (a 600 DPI una página A4 ocupa decenas de MB en el pipeline).
pub fn page_capacity(workers: usize) -> usize {
    workers.saturating_mul(2).clamp(2, 32)
}

// ---------------------------------------------------------------------------
// Métricas de bytes en vuelo (para las pruebas de rendimiento)
// ---------------------------------------------------------------------------

static INFLIGHT_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PEAK_INFLIGHT_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn track_send(bytes: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let current = INFLIGHT_BYTES.fetch_add(bytes, Relaxed) + bytes;
    PEAK_INFLIGHT_BYTES.fetch_max(current, Relaxed);
}

fn track_consume(bytes: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    INFLIGHT_BYTES.fetch_sub(bytes, Relaxed);
}

/// Reinicia las métricas del pipeline (antes de cada escenario medido).
pub fn reset_stream_metrics() {
    use std::sync::atomic::Ordering::Relaxed;
    INFLIGHT_BYTES.store(0, Relaxed);
    PEAK_INFLIGHT_BYTES.store(0, Relaxed);
}

/// Pico de bytes de JPEG que el pipeline retuvo sin escribir desde el último
/// [`reset_stream_metrics`]. Aproximación portable de la memoria máxima del
/// pipeline (no incluye los buffers temporales de píxeles de cada página).
pub fn peak_inflight_bytes() -> usize {
    PEAK_INFLIGHT_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Bytes de JPEG en vuelo en este momento (0 en reposo).
pub fn current_inflight_bytes() -> usize {
    INFLIGHT_BYTES.load(std::sync::atomic::Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Flujo de páginas
// ---------------------------------------------------------------------------

/// Referencias compartidas por todas las tareas de renderizado de un PDF.
///
/// Agrupa los settings (compartibles: `Sync`) y los canales del pipeline para
/// que [`render_page_task`] pueda ser una función genérica: así `page` y
/// `cache` unifican su lifetime `'a` en cada llamada (la API de Hayro exige
/// `&'a Page<'a>` y `&RenderCache<'a>` con el mismo `'a`).
struct RenderCtx<'a> {
    window: &'a PageWindow,
    tx: &'a Mutex<Sender<PageMessage>>,
    interpreter: &'a InterpreterSettings,
    render: &'a RenderSettings,
    pixmap: &'a PixmapSettings,
    conversion: &'a ConversionSettings,
    page_bar: &'a ProgressBar,
}

/// Renderiza una página, aplica filtros, la codifica a JPEG y la envía a la
/// cola con su índice para que el consumidor pueda reordenarla.
///
/// Si la ventana no admite aún la página (backpressure) bloquea hasta que
/// caben `capacity` páginas a partir de las ya escritas. Tras un `abort` del
/// consumidor desiste sin renderizar ni enviar.
fn render_page_task<'a>(
    index: usize,
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    ctx: &RenderCtx<'_>,
) {
    // Backpressure: la página solo se renderiza cuando la ventana la admite
    // (memoria acotada a `capacity` páginas por PDF).
    ctx.window.wait_for_slot(index);
    if ctx.window.is_aborted() {
        return;
    }
    // Un pánico de Hayro en una página dañada no debe tumbar el lote: se
    // convierte en un error de esa página.
    let result = catch_unwind(AssertUnwindSafe(|| {
        render_page(
            index,
            page,
            cache,
            ctx.interpreter,
            ctx.render,
            ctx.pixmap,
            ctx.conversion,
            Some(ctx.page_bar),
        )
    }));
    let result = match result {
        Ok(result) => result,
        Err(_) => Err(AppError::new(
            ErrorKind::Pdf,
            format!("Pánico al renderizar la página {}", index + 1),
        )),
    };
    let message = PageMessage {
        index,
        result: result.map(|(name, bytes)| {
            track_send(bytes.len());
            (name, bytes)
        }),
    };
    // Si el consumidor ya no recibe (abortó o terminó), el envío falla: se
    // aborta la ventana para liberar al resto de productores.
    if ctx.tx.lock().unwrap_or_else(|e| e.into_inner()).send(message).is_err() {
        ctx.window.abort();
    }
}

/// Finaliza y limpia la barra de páginas aunque el flujo termine con error.
struct PageBarGuard(ProgressBar);

impl Drop for PageBarGuard {
    fn drop(&mut self) {
        self.0.finish_and_clear();
    }
}

/// Renderiza todas las páginas de un PDF y las entrega, en orden, al closure
/// `write_entry` (el único escritor del CBZ). Devuelve el número de entradas
/// escritas; un PDF sin páginas devuelve `Ok(0)` sin crear ninguna entrada.
///
/// - `parallel`: usa el pool `pool` para renderizar páginas concurrentemente;
///   con `false` renderiza en serie reutilizando un único [`RenderCache`] por
///   PDF (el uso previsto por la API de Hayro).
/// - `capacity`: páginas máximas en vuelo (ver [`page_capacity`]).
/// - `write_entry`: recibe `(nombre_entrada, jpeg)` en el orden original de
///   las páginas. Si devuelve error, el flujo se detiene y ese error se
///   propaga.
pub fn stream_pdf_to_writer(
    pdf_path: &std::path::Path,
    conversion: &ConversionSettings,
    parallel: bool,
    capacity: usize,
    pool: &ThreadPool,
    progress: &MultiProgress,
    mut write_entry: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<usize> {
    // Abrir el PDF de forma temprana: los errores de apertura (archivo
    // ilegible, PDF inválido o cifrado) se reportan antes de crear la
    // infraestructura del pipeline.
    let pdf = open_pdf(pdf_path)?;
    let pages = pdf.pages();
    if pages.is_empty() {
        return Ok(0);
    }
    let page_count = pages.len();

    // Barra de progreso por PDF (páginas renderizadas). El guard la limpia
    // también en los caminos de error; el productor comparte una referencia
    // al campo dentro del guard (la barra no se mueve después).
    let bar = progress.add(ProgressBar::new(page_count as u64));
    bar.set_style(
        ProgressStyle::default_bar()
            .template("[{elapsed_precise}] {bar:40.cyan/blue} {pos}/{len} páginas ({msg})")
            .unwrap()
            .progress_chars("#>-"),
    );
    bar.set_message(
        pdf_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
    );
    let _bar_guard = PageBarGuard(bar);
    let page_bar = &_bar_guard.0;

    // Settings compartidos por todas las páginas del PDF: son `Clone/Copy` o
    // `Sync` y no llevan estado por página, así que crearlos una vez y
    // compartirlos por referencia es seguro. El `RenderCache` no puede
    // compartirse entre hilos (contiene `Rc<RefCell<_>>`), así que se crea
    // por página en modo paralelo y por PDF en modo serie.
    let scale = conversion.dpi as f32 / 72.0;
    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };

    let window = Arc::new(PageWindow::new(capacity));
    let (tx, rx) = channel::<PageMessage>();

    let mut failure: Option<AppError> = None;
    let mut written = 0usize;

    // El productor y el consumidor corren concurrentemente: el productor
    // renderiza y encola; el consumidor (hilo llamante) escribe en orden.
    // `thread::scope` permite que el productor use referencias prestadas
    // (`pages`, `pdf`) sin necesidad de que sean `'static`.
    thread::scope(|scope| {
        let producer_window = Arc::clone(&window);
        let producer = scope.spawn(move || {
            let tx = Mutex::new(tx);
            let ctx = RenderCtx {
                window: &producer_window,
                tx: &tx,
                interpreter: &interpreter_settings,
                render: &render_settings,
                pixmap: &pixmap_settings,
                conversion,
                page_bar,
            };

            if parallel {
                // RenderCache no es Send/Sync (Rc<RefCell<_>>): en paralelo se
                // crea una caché independiente por página.
                pool.install(|| {
                    pages
                        .par_iter()
                        .enumerate()
                        .for_each(|(index, page)| {
                            render_page_task(index, page, &RenderCache::new(), &ctx)
                        });
                });
            } else {
                // Serie: una única caché compartida por todas las páginas del
                // PDF, el uso para el que está diseñada la API de Hayro.
                let cache = RenderCache::new();
                for (index, page) in pages.iter().enumerate() {
                    render_page_task(index, page, &cache, &ctx);
                }
            }
            // Al salir, `tx` (único Sender) se destruye y el consumidor
            // observa la desconexión de la cola.
        });

        // -- Consumidor: reordena y escribe en el orden original ------------

        let mut pending: BTreeMap<usize, PageMessage> = BTreeMap::new();
        let mut next = 0usize; // próxima entrada que se escribirá
        let mut received = 0usize;

        while received < page_count {
            let message = match rx.recv() {
                Ok(message) => message,
                Err(_) => break, // el productor terminó o abortó
            };
            received += 1;

            if failure.is_some() {
                // Ya hay un error: solo se drena la cola (sin escribir) hasta
                // que el productor termine, para no dejarlo bloqueado.
                if let Ok((_, bytes)) = &message.result {
                    track_consume(bytes.len());
                }
                continue;
            }

            pending.insert(message.index, message);

            // Escribe todas las entradas consecutivas ya disponibles.
            while let Some(message) = pending.remove(&next) {
                match message.result {
                    Ok((name, bytes)) => {
                        if let Err(error) = write_entry(&name, &bytes) {
                            failure = Some(error);
                            break;
                        }
                        track_consume(bytes.len());
                        written += 1;
                    }
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
                window.advance();
                next += 1;
            }
            if failure.is_some() {
                // Despierta a los productores bloqueados en la ventana: ya no
                // se escribirán más entradas y `written` no avanzará.
                window.abort();
            }
        }

        // Espera a que el productor termine antes de salir del scope.
        let _ = producer.join();
    });

    match failure {
        Some(error) => Err(error),
        None if written < page_count => Err(AppError::new(
            ErrorKind::Transient,
            format!(
                "El renderizado de {} terminó tras {} de {} páginas",
                pdf_path.display(),
                written,
                page_count
            ),
        )),
        None => Ok(written),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Espera (con tope) a que un hilo termine; devuelve si terminó.
    fn finished_within(handle: &thread::JoinHandle<()>, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        handle.is_finished()
    }

    // ------------------------------------------------------------------
    // page_capacity
    // ------------------------------------------------------------------

    #[test]
    fn page_capacity_derives_from_workers() {
        assert_eq!(page_capacity(1), 2); // mínimo 2 para solapar el pipeline
        assert_eq!(page_capacity(2), 4);
        assert_eq!(page_capacity(4), 8);
        assert_eq!(page_capacity(16), 32);
        assert_eq!(page_capacity(32), 32); // techo
        assert_eq!(page_capacity(1000), 32);
    }

    // ------------------------------------------------------------------
    // PageWindow
    // ------------------------------------------------------------------

    #[test]
    fn window_admits_first_capacity_pages_without_blocking() {
        let window = PageWindow::new(2);
        window.wait_for_slot(0);
        window.wait_for_slot(1);
        assert!(!window.is_aborted());
    }

    #[test]
    fn window_blocks_beyond_capacity_until_advance() {
        let window = Arc::new(PageWindow::new(2));
        window.wait_for_slot(0);
        window.wait_for_slot(1);

        // La página 2 no cabe (2 >= 0 + 2): el waiter debe bloquearse.
        let waiter = {
            let window = Arc::clone(&window);
            thread::spawn(move || {
                window.wait_for_slot(2);
            })
        };
        thread::sleep(Duration::from_millis(50));
        assert!(
            !waiter.is_finished(),
            "wait_for_slot(2) debe estar bloqueado con written=0"
        );

        // Tras escribir dos entradas (written = 2), la página 2 cabe.
        window.advance();
        window.advance();
        assert!(
            finished_within(&waiter, Duration::from_secs(2)),
            "wait_for_slot(2) debió despertar tras advance()x2"
        );
    }

    #[test]
    fn window_one_advance_unblocks_exactly_one_page() {
        let window = Arc::new(PageWindow::new(2));
        // written=0, capacity=2: caben las páginas 0 y 1; la 2 no.
        let waiter = {
            let window = Arc::clone(&window);
            thread::spawn(move || window.wait_for_slot(2))
        };
        window.advance(); // written=1 => 2 < 1+2 => la página 2 ya cabe
        assert!(finished_within(&waiter, Duration::from_secs(2)));

        // La página 3 todavía no: 3 >= 1+2.
        let waiter2 = {
            let window = Arc::clone(&window);
            thread::spawn(move || window.wait_for_slot(3))
        };
        thread::sleep(Duration::from_millis(50));
        assert!(
            !waiter2.is_finished(),
            "wait_for_slot(3) debe seguir bloqueado con written=1"
        );
        window.advance(); // written=2 => 3 < 2+2
        assert!(finished_within(&waiter2, Duration::from_secs(2)));
    }

    #[test]
    fn window_abort_wakes_blocked_waiters() {
        let window = Arc::new(PageWindow::new(1));
        window.wait_for_slot(0); // ocupado (written=0, cap=1)

        let waiter = {
            let window = Arc::clone(&window);
            thread::spawn(move || {
                window.wait_for_slot(1); // bloqueado: 1 >= 0+1
                window.is_aborted()
            })
        };
        thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished(), "debe estar bloqueado antes del abort");

        window.abort();
        let aborted = waiter.join().expect("el waiter termina tras abort");
        assert!(aborted, "is_aborted debe ser true tras despertar");
        assert!(window.is_aborted());
    }

    #[test]
    fn window_wait_for_slot_after_abort_returns_immediately() {
        let window = PageWindow::new(1);
        window.abort();
        // No debe bloquearse ni siquiera con índices lejanos.
        window.wait_for_slot(1_000_000);
        assert!(window.is_aborted());
    }

    // ------------------------------------------------------------------
    // Métricas
    // ------------------------------------------------------------------

    #[test]
    fn metrics_reset_to_zero() {
        reset_stream_metrics();
        track_send(1024);
        assert_eq!(current_inflight_bytes(), 1024);
        assert_eq!(peak_inflight_bytes(), 1024);
        track_consume(1024);
        assert_eq!(current_inflight_bytes(), 0);
        assert_eq!(peak_inflight_bytes(), 1024); // el pico se conserva
        reset_stream_metrics();
        assert_eq!(peak_inflight_bytes(), 0);
        assert_eq!(current_inflight_bytes(), 0);
    }
}
