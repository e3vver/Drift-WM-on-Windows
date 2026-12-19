fn noise(x: f32, y: f32) -> f32 {
    fn hash(x: i32, y: i32) -> f32 {
        let n = (x as u32).wrapping_mul(0x9e3779b1) ^ (y as u32).wrapping_mul(0x85ebca77);
        let h = (n ^ (n >> 16)).wrapping_mul(0x7feb352d);
        (h ^ (h >> 15)) as f32 / u32::MAX as f32
    }
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let ease = |v: f32| v * v * (3. - 2. * v);
    let (u, v) = (ease(x - i as f32), ease(y - j as f32));
    let row = |k| hash(i, k) * (1. - u) + hash(i + 1, k) * u;
    row(j) * (1. - v) + row(j + 1) * v
}
fn fbm(mut x: f32, mut y: f32) -> f32 {
    let (mut value, mut amplitude) = (0., 0.54);
    for _ in 0..4 {
        value += amplitude * noise(x, y);
        (x, y) = (1.61 * x - 1.22 * y + 11., 1.22 * x + 1.61 * y + 3.);
        amplitude *= 0.48;
    }
    value
}
pub fn background(t: f32) -> slint::Image {
    const W: usize = 256;
    const H: usize = 144;
    let mut field = vec![0f32; W * H];
    for (i, p) in field.iter_mut().enumerate() {
        let x = (i % W) as f32 / W as f32;
        let y = (i / W) as f32 / H as f32;
        let warp = fbm(2.6 * x + t * 0.19, 2.1 * y - t * 0.12);
        let f = fbm(3. * x - t * 0.17, 3.8 * y + warp * 2.1 + t * 0.08);
        let d = y + 0.38 * x - 1.32 + 0.84 * warp;
        *p = 9. + (10. + 125. * f * f) * (0.34 + x * 0.86) / (1. + 22. * d * d);
    }
    let mut tmp = vec![0f32; W * H];
    for step in [1, W] {
        let size = if step == 1 { W } else { H };
        for (i, p) in tmp.iter_mut().enumerate() {
            let j = i / step % size;
            let at = |offset: isize| {
                field[i - j * step + j.saturating_add_signed(offset).min(size - 1) * step]
            };
            *p = (at(-2) + 4. * at(-1) + 6. * at(0) + 4. * at(1) + at(2)) / 16.;
        }
        std::mem::swap(&mut tmp, &mut field);
    }
    let mut pixels =
        slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new((W * 4) as u32, (H * 4) as u32);
    for (y, row) in pixels
        .make_mut_slice()
        .as_chunks_mut::<{ W * 4 }>()
        .0
        .iter_mut()
        .enumerate()
    {
        let a = y / 4 * W;
        let b = (y / 4 + 1).min(H - 1) * W;
        let f = (y % 4) as f32 * 0.25;
        let sample = |i| field[a + i] * (1. - f) + field[b + i] * f;
        let mut left: f32 = sample(0usize);
        for (x, chunk) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let right = sample((x + 1).min(W - 1));
            for (j, p) in chunk.iter_mut().enumerate() {
                let v = (left + (right - left) * j as f32 * 0.25).round() as u8;
                *p = slint::Rgb8Pixel::new(v, v, v);
            }
            left = right;
        }
    }
    slint::Image::from_rgb8(pixels)
}
