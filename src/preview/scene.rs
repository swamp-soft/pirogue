//! Static local geometry. Positions and normals are validated before the
//! immutable GPU upload. Materials never trigger external file or URI reads.
mod glb;
use crate::{files::invalid, job::Control};
use glam::Vec3;
use std::io;

const MAX_TRIANGLES: usize = 1_000_000;
const MAX_COORD: f32 = 1.0e8;
const DEFAULT: Vec3 = Vec3::new(0.35, 0.66, 0.85);

#[derive(Default, Debug)]
pub struct Scene {
    /// Position, normal, linear albedo. One sequential draw, no index lookups.
    pub vertices: Vec<[f32; 9]>,
    pub dimensions: [f32; 3],
    attempted: usize,
}

impl Scene {
    pub fn parse(kind: &str, data: &[u8], ctl: &Control) -> io::Result<Self> {
        let mut scene = Self::default();
        ctl.check()?;
        match kind {
            "obj" => scene.obj(super::utf8(data)?, ctl)?,
            "stl" => scene.stl(data, ctl)?,
            "glb" => glb::read(data, &mut scene, ctl)?,
            _ => return Err(invalid("Unsupported 3D format")),
        }
        ctl.check()?;
        if scene.vertices.is_empty() {
            return Err(invalid("No non-degenerate triangles"));
        }
        let mut min = Vec3::splat(MAX_COORD);
        let mut max = Vec3::splat(-MAX_COORD);
        for v in &scene.vertices {
            let p = Vec3::from_slice(v);
            min = min.min(p);
            max = max.max(p);
        }
        scene.dimensions = (max - min).to_array();
        let center = (min + max) * 0.5;
        let radius = (max - min).length() * 0.5;
        if radius < 1e-10 || !radius.is_finite() {
            return Err(malformed());
        }
        let mut far = 0.0_f32;
        for v in &mut scene.vertices {
            let pos = (Vec3::from_slice(v) - center) / radius;
            far = far.max(pos.length_squared());
            v[..3].copy_from_slice(&pos.to_array());
        }
        let scale = far.sqrt().recip();
        if !scale.is_finite() {
            return Err(malformed());
        }
        for v in &mut scene.vertices {
            for c in &mut v[..3] {
                *c *= scale;
            }
        }
        Ok(scene)
    }
    pub fn triangles(&self) -> usize {
        self.vertices.len() / 3
    }

    fn triangle(&mut self, p: [Vec3; 3], n: [Vec3; 3], color: [Vec3; 3]) -> io::Result<()> {
        self.attempted += 1;
        if self.attempted > MAX_TRIANGLES {
            return Err(invalid("Model exceeds one million triangles"));
        }
        if !p.iter().all(|p| valid(*p)) {
            return Err(malformed());
        }
        let Some(face) = (p[1] - p[0]).cross(p[2] - p[0]).try_normalize() else {
            return Ok(());
        };
        for i in 0..3 {
            let pos = p[i];
            let norm = n[i]
                .try_normalize()
                .filter(|v| v.is_finite())
                .unwrap_or(face);
            let col = color[i].clamp(Vec3::ZERO, Vec3::ONE);
            if !col.is_finite() {
                return Err(malformed());
            }
            self.vertices.push([
                pos.x, pos.y, pos.z, norm.x, norm.y, norm.z, col.x, col.y, col.z,
            ]);
        }
        Ok(())
    }

    fn obj(&mut self, text: &str, ctl: &Control) -> io::Result<()> {
        let mut points = Vec::new();
        let mut normals = Vec::new();
        let mut colors = Vec::new();
        let mut face = Vec::new();
        for line in text.lines() {
            ctl.check()?;
            let mut fields = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_ascii_whitespace();
            match fields.next() {
                Some("v") => {
                    if points.len() >= 2_000_000 {
                        return Err(invalid("Too many OBJ vertices"));
                    }
                    points.push(vector(&mut fields)?);
                    let color = if let (Some(r), Some(g), Some(b)) =
                        (fields.next(), fields.next(), fields.next())
                    {
                        Vec3::new(num(r)?, num(g)?, num(b)?)
                    } else {
                        DEFAULT
                    };
                    colors.push(color);
                }
                Some("vn") => {
                    if normals.len() >= 2_000_000 {
                        return Err(invalid("Too many OBJ normals"));
                    }
                    normals.push(vector(&mut fields)?);
                }
                Some("f") => {
                    face.clear();
                    for part in fields {
                        if face.len() >= 4096 {
                            return Err(invalid("OBJ face has too many sides"));
                        }
                        let mut pieces = part.split('/');
                        let pos = index(pieces.next().ok_or_else(malformed)?, points.len())?;
                        let normal = if let Some(i) = pieces.nth(1).filter(|s| !s.is_empty()) {
                            normals[index(i, normals.len())?]
                        } else {
                            Vec3::ZERO
                        };
                        face.push((points[pos], normal, colors[pos]));
                    }
                    if face.len() < 3 {
                        return Err(malformed());
                    }
                    for i in 2..face.len() {
                        let tri = [face[0], face[i - 1], face[i]];
                        self.triangle(tri.map(|v| v.0), tri.map(|v| v.1), tri.map(|v| v.2))?;
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }

    fn stl(&mut self, data: &[u8], ctl: &Control) -> io::Result<()> {
        if let Some(header) = data.get(80..84) {
            let n = u32::from_le_bytes(header.try_into().map_err(|_| malformed())?) as usize;
            if n <= MAX_TRIANGLES && 84 + n * 50 == data.len() {
                for record in data[84..].as_chunks::<50>().0 {
                    ctl.check()?;
                    let p = [12, 24, 36].map(|offset| vec_le(&record[offset..]));
                    self.triangle(p, [Vec3::ZERO; 3], [DEFAULT; 3])?;
                }
                return Ok(());
            }
        }
        let text = super::utf8(data).map_err(|_| invalid("Unsupported or truncated binary STL"))?;
        let mut p = [Vec3::ZERO; 3];
        let mut count = 0;
        for line in text.lines() {
            ctl.check()?;
            let mut parts = line.split_ascii_whitespace();
            if parts.next() != Some("vertex") {
                continue;
            }
            p[count] = vector(&mut parts)?;
            count += 1;
            if count == 3 {
                self.triangle(p, [Vec3::ZERO; 3], [DEFAULT; 3])?;
                count = 0
            }
        }
        if count != 0 {
            return Err(malformed());
        }
        Ok(())
    }
}

fn malformed() -> io::Error {
    invalid("Malformed model, invalid coordinates or index")
}
fn valid(x: Vec3) -> bool {
    x.is_finite() && x.abs().max_element() <= MAX_COORD
}
fn num(s: &str) -> io::Result<f32> {
    s.parse::<f32>()
        .ok()
        .filter(|x| x.is_finite() && x.abs() <= MAX_COORD)
        .ok_or_else(malformed)
}
fn vector<'a>(parts: &mut impl Iterator<Item = &'a str>) -> io::Result<Vec3> {
    let mut c = || num(parts.next().ok_or_else(malformed)?);
    Ok(Vec3::new(c()?, c()?, c()?))
}
fn vec_le(bytes: &[u8]) -> Vec3 {
    let [x, y, z] =
        [0, 4, 8].map(|i| f32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]));
    Vec3::new(x, y, z)
}
fn index(txt: &str, n: usize) -> io::Result<usize> {
    let i = txt.parse::<i64>().map_err(|_| malformed())?;
    let at = if i >= 1 { i - 1 } else { n as i64 + i };
    usize::try_from(at)
        .ok()
        .filter(|&x| x < n)
        .ok_or_else(malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn obj_normals_faces_and_inert_materials() {
        let s=Scene::parse("obj",b"mtllib external\nv 0 0 0\nv 0 1 0\nv 1 1 0\nv 1 0 0\nvn 0 0 1\nf -4//1 -3//1 -2//1 -1//1",&Control::default()).unwrap();
        assert_eq!(s.triangles(), 2);
        assert_eq!(s.dimensions, [1., 1., 0.]);
        assert!(
            s.vertices
                .iter()
                .all(|v| Vec3::from_slice(v).length() <= 1.00001 && v[5] == 1.)
        );
    }
    #[test]
    fn both_stl_encodings() {
        let c = Control::default();
        let ascii = b"solid part\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendsolid";
        let mut binary = vec![0; 134];
        binary[..5].copy_from_slice(b"solid");
        binary[80] = 1;
        binary[108..112].copy_from_slice(&1.0f32.to_le_bytes());
        binary[124..128].copy_from_slice(&1.0f32.to_le_bytes());
        assert_eq!(
            Scene::parse("stl", ascii, &c).unwrap().vertices,
            Scene::parse("stl", &binary, &c).unwrap().vertices
        );
        assert!(Scene::parse("stl", &binary[..130], &c).is_err());
    }
    #[test]
    fn malformed_models_fail_closed() {
        for example in [
            "v NaN 0 1",
            "v 0 0 1\nf 0 1 1",
            "v 1 2 3\nf 1 2 3",
            "v 1 2 3\nf -9223372036854775808 0 1",
            "f 1 2 3",
            "v 0 0 0\nf 1 1 1",
        ] {
            assert!(Scene::parse("obj", example.as_bytes(), &Control::default()).is_err());
        }
    }
}
