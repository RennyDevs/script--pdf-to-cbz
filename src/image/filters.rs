//! Filtros puros de RGB.

/// Invierte los colores de una imagen RGB preservando el rango de intensidad de
/// cada canal y manteniendo el color original (no escala de grises).
///
/// Cada canal R, G, B se invierte por separado: se normaliza por el mínimo y
/// máximos reales de ese canal, se aplica `1 - norm` y se devuelve al rango
/// original. Si un canal es uniforme (sin contraste) se deja sin cambios.
pub fn invert_colors_preserving_range(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    let total = (width * height) as usize;

    let mut r_vals: Vec<f32> = Vec::with_capacity(total);
    let mut g_vals: Vec<f32> = Vec::with_capacity(total);
    let mut b_vals: Vec<f32> = Vec::with_capacity(total);

    for pixel in rgb.chunks_exact(3) {
        r_vals.push(pixel[0] as f32);
        g_vals.push(pixel[1] as f32);
        b_vals.push(pixel[2] as f32);
    }

    let channel_range = |vals: &[f32]| -> (f32, f32) {
        vals.iter()
            .copied()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(mn, mx), v| {
                (mn.min(v), mx.max(v))
            })
    };

    let (r_min, r_max) = channel_range(&r_vals);
    let (g_min, g_max) = channel_range(&g_vals);
    let (b_min, b_max) = channel_range(&b_vals);

    let invert_channel = |v: f32, vmin: f32, vmax: f32| -> u8 {
        if vmax == vmin {
            // Canal sin contraste: se deja igual
            return v.clamp(0.0, 255.0) as u8;
        }
        let range = vmax - vmin;
        let norm = (v - vmin) / range;
        let out_norm = 1.0 - norm;
        (out_norm * range + vmin).clamp(0.0, 255.0) as u8
    };

    let mut out = Vec::with_capacity(rgb.len());
    for i in 0..total {
        out.push(invert_channel(r_vals[i], r_min, r_max));
        out.push(invert_channel(g_vals[i], g_min, g_max));
        out.push(invert_channel(b_vals[i], b_min, b_max));
    }

    debug_assert_eq!(out.len(), rgb.len(), "{width}x{height}");
    out
}

/// Convierte una imagen RGB a escala de grises (luminancia ponderada) sin
/// invertir los colores. Cada canal R, G, B se establece al mismo valor gris.
pub fn to_grayscale(rgb: &mut [u8]) {
    for pixel in rgb.chunks_exact_mut(3) {
        let gray =
            (0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32) as u8;
        pixel[0] = gray;
        pixel[1] = gray;
        pixel[2] = gray;
    }
}

/// Ajuste combinado de brillo, contraste y gamma sobre una imagen RGB usando
/// una tabla de búsqueda (LUT) por canal.
///
/// - `brightness`: desplazamiento aditivo en porcentaje (-100..=100).
/// - `contrast`: factor de contraste alrededor del punto medio 0.5 (1.0 = sin cambio).
/// - `gamma`: corrección gamma (1.0 = sin cambio; >1 aclara medios tonos,
///   <1 los oscurece; se aplica como `v^(1/gamma)`).
pub fn adjust_brightness_contrast_gamma(rgb: &mut [u8], brightness: f32, contrast: f32, gamma: f32) {
    // Parámetros neutros: contrato exacto de identidad. Sin esta guarda, la
    // aritmética f32 de la LUT ((v - 0.5) * contraste + 0.5) puede introducir
    // deriva de ±1 en algunos niveles según la plataforma.
    if brightness == 0.0 && contrast == 1.0 && gamma == 1.0 {
        return;
    }

    let mut lut = [0u8; 256];
    for i in 0..=255u8 {
        let mut v = i as f32 / 255.0;
        v = (v - 0.5) * contrast + 0.5;
        v = v + brightness / 100.0;
        if gamma > 0.0 {
            v = v.powf(1.0 / gamma);
        }
        lut[i as usize] = (v.clamp(0.0, 1.0) * 255.0) as u8;
    }
    for pixel in rgb.chunks_exact_mut(3) {
        pixel[0] = lut[pixel[0] as usize];
        pixel[1] = lut[pixel[1] as usize];
        pixel[2] = lut[pixel[2] as usize];
    }
}

/// Binarización blanco/negro. Cada píxel se vuelve blanco (255) si su
/// luminancia es mayor o igual al umbral, o negro (0) en caso contrario.
pub fn binarize(rgb: &mut [u8], threshold: u8) {
    for pixel in rgb.chunks_exact_mut(3) {
        let gray =
            (0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32) as u8;
        let v = if gray >= threshold { 255 } else { 0 };
        pixel[0] = v;
        pixel[1] = v;
        pixel[2] = v;
    }
}

/// Devuelve la luminancia promedio normalizada (0.0-1.0) de una imagen RGB.
pub fn average_luminance(rgb: &[u8]) -> f32 {
    let mut sum: f32 = 0.0;
    let mut count: usize = 0;
    for pixel in rgb.chunks_exact(3) {
        let g = 0.299 * pixel[0] as f32 + 0.587 * pixel[1] as f32 + 0.114 * pixel[2] as f32;
        sum += g;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    (sum / count as f32) / 255.0
}

/// Indica si la página cumple el umbral de brillo para ser invertida.
/// Si `threshold <= 0.0`, siempre devuelve true.
pub fn meets_threshold(rgb: &[u8], threshold: f32) -> bool {
    if threshold <= 0.0 {
        return true;
    }
    average_luminance(rgb) > threshold
}
