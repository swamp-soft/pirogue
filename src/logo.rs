//! The same pirogue, paddle and wake for the title bar, desktop and PE icon.
//! Supersample once at build time so application startup only copies the bytes.
type Ink = [u8; 3];

/// The four colors of the mark: background, hull, paddle and wake.
pub struct Inks {
    base: Ink,
    hull: Ink,
    paddle: Ink,
    water: Ink,
}

/// Every theme but airceo, and the PE icon and packages.
pub const DEFAULT: Inks = Inks {
    base: [0x10, 0x24, 0x23],
    hull: [0xb9, 0xe6, 0x78],
    paddle: [0xff, 0xbd, 0x70],
    water: [0x68, 0xd8, 0xcd],
};

/// The airceo theme: indigo graphite, neon blue hull, orange paddle, violet wake.
pub const AIRCEO: Inks = Inks {
    base: [0x16, 0x19, 0x2e],
    hull: [0x3d, 0xb9, 0xff],
    paddle: [0xff, 0xb2, 0x5e],
    water: [0xae, 0x9d, 0xff],
};

fn sample(x: f32, y: f32, ink: &Inks) -> Option<Ink> {
    let u = (x - 32.).abs();
    let v = (y - 32.).abs();
    let a = (u - 18.).max(0.);
    let b = (v - 18.).max(0.);
    if a * a + b * b > 169. {
        return None;
    }

    // Distance along and across the paddle from the top of the shaft.
    let t = (45. - x) * 0.6 + (y - 10.) * 0.8;
    let d = ((45. - x) * 0.8 - (y - 10.) * 0.6).abs();
    if (-1.0..=2.5).contains(&t) && d <= 4.
        || (2.0..=37.).contains(&t) && d <= 1.95
        || (33.0..=50.).contains(&t) && d <= (2. + (t - 33.) * 0.65).min(5.).min(53. - t)
    {
        return Some(ink.paddle);
    }
    // A narrow cut keeps the blade distinct from the gunwale at small sizes.
    if t > 18. && d < (4. + (t - 33.).max(0.) * 0.65).min(7.) {
        return Some(ink.base);
    }
    if u <= 26. && y >= 32. - u * u / 90. && y <= 44. - (u - 13.).max(0.).powi(2) / 8.5 {
        return Some(ink.hull);
    }
    if (47.0..50.).contains(&y) && (24.0..48.).contains(&x)
        || (52.0..55.).contains(&y) && (29.0..41.).contains(&x)
    {
        return Some(ink.water);
    }
    Some(ink.base)
}

pub fn rgba(size: u32, ink: &Inks) -> Vec<u8> {
    assert!((16..=1024).contains(&size));
    let scale = 64.0 / size as f32;
    let mut output = Vec::with_capacity((4 * size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut coverage = 0;
            let mut sum = [0_u32; 3];
            for j in 0..4 {
                for i in 0..4 {
                    let px = x as f32 + (i as f32 + 0.5) / 4.;
                    let py = y as f32 + (j as f32 + 0.5) / 4.;
                    if let Some(rgb) = sample(px * scale, py * scale, ink) {
                        for (channel, value) in sum.iter_mut().zip(rgb) {
                            *channel += u32::from(value);
                        }
                        coverage += 1;
                    }
                }
            }
            output.extend(sum.map(|v| (v / coverage.max(1)) as u8));
            output.push(((coverage * 255 + 8) / 16) as u8);
        }
    }
    output
}
