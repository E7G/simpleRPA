use anyhow::{ensure, Result};
use image::GrayImage;
use rustfft::{num_complex::Complex32, FftPlanner};

pub fn find(
    frame: &GrayImage,
    template: &GrayImage,
    confidence: f32,
) -> Result<Option<(u32, u32)>> {
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let (tw, th) = (template.width() as usize, template.height() as usize);
    ensure!(tw > 0 && th > 0 && width > 0 && height > 0, "空截图或模板");
    if tw > width || th > height {
        return Ok(None);
    }
    let fw = (width + tw - 1).next_power_of_two();
    let fh = (height + th - 1).next_power_of_two();
    ensure!(
        fw.saturating_mul(fh) <= 8_388_608,
        "截图与模板尺寸超过匹配上限"
    );

    let count = (tw * th) as f64;
    let mean = template.as_raw().iter().map(|&v| f64::from(v)).sum::<f64>() / count;
    let variance = template
        .as_raw()
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>();
    let stride = width + 1;
    let mut sum = vec![0_f64; stride * (height + 1)];
    let mut squares = sum.clone();
    let mut signal = vec![Complex32::default(); fw * fh];
    for (y, row) in frame.as_raw().chunks_exact(width).enumerate() {
        let (mut row_sum, mut row_squares) = (0., 0.);
        for (x, &pixel) in row.iter().enumerate() {
            let value = f64::from(pixel);
            signal[y * fw + x].re = value as f32;
            row_sum += value;
            row_squares += value * value;
            let i = (y + 1) * stride + x + 1;
            sum[i] = sum[i - stride] + row_sum;
            squares[i] = squares[i - stride] + row_squares;
        }
    }
    if variance > 0. {
        let mut filter = vec![Complex32::default(); fw * fh];
        for (y, row) in template.as_raw().chunks_exact(tw).enumerate() {
            for (x, &pixel) in row.iter().enumerate() {
                filter[(th - y - 1) * fw + tw - x - 1].re = (f64::from(pixel) - mean) as f32;
            }
        }
        transform(&mut signal, fw, fh, false);
        transform(&mut filter, fw, fh, false);
        for (value, mask) in signal.iter_mut().zip(filter) {
            *value *= mask;
        }
        transform(&mut signal, fw, fh, true);
    }
    let area = |table: &[f64], x: usize, y: usize| {
        table[(y + th) * stride + x + tw]
            - table[y * stride + x + tw]
            - table[(y + th) * stride + x]
            + table[y * stride + x]
    };
    let mut best = None;
    let mut best_score = f64::NEG_INFINITY;
    for y in 0..=height - th {
        for x in 0..=width - tw {
            let s = area(&sum, x, y);
            let s2 = area(&squares, x, y);
            let denominator = (variance * (s2 - s * s / count).max(0.)).sqrt();
            let score = if variance == 0. {
                let error = (s2 - 2. * mean * s + mean * mean * count).max(0.);
                1. - (error / count).sqrt() / 255.
            } else if denominator > 0. {
                let cross = f64::from(signal[(y + th - 1) * fw + x + tw - 1].re);
                (cross / ((fw * fh) as f64 * denominator)).clamp(-1., 1.)
            } else {
                -1.
            };
            if score >= f64::from(confidence) && score > best_score {
                best_score = score;
                best = Some(((x + tw / 2) as u32, (y + th / 2) as u32));
            }
        }
    }
    Ok(best)
}

fn transform(data: &mut [Complex32], width: usize, height: usize, inverse: bool) {
    let mut planner = FftPlanner::new();
    let row = planner.plan_fft(
        width,
        if inverse {
            rustfft::FftDirection::Inverse
        } else {
            rustfft::FftDirection::Forward
        },
    );
    let column = planner.plan_fft(height, row.fft_direction());
    let mut scratch = vec![
        Complex32::default();
        row.get_inplace_scratch_len()
            .max(column.get_inplace_scratch_len())
    ];
    for values in data.chunks_exact_mut(width) {
        row.process_with_scratch(values, &mut scratch);
    }
    let mut values = vec![Complex32::default(); height];
    for x in 0..width {
        for (y, value) in values.iter_mut().enumerate() {
            *value = data[y * width + x];
        }
        column.process_with_scratch(&mut values, &mut scratch);
        for (y, value) in values.iter().enumerate() {
            data[y * width + x] = *value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_template_centers_and_rejects_flat_frames() {
        let frame =
            GrayImage::from_raw(4, 3, vec![2, 16, 5, 7, 8, 20, 120, 6, 19, 250, 40, 3]).unwrap();
        let crop = image::imageops::crop_imm(&frame, 1, 1, 2, 2).to_image();
        assert_eq!(find(&frame, &crop, 0.999).unwrap(), Some((2, 2)));
        assert_eq!(find(&GrayImage::new(4, 3), &crop, 0.9).unwrap(), None);
    }
}
