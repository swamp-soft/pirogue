//! Self-contained glTF 2.0 binary scene, static triangle meshes only.
//! https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html
use super::{Scene, Vec3, malformed, vec_le};
use crate::{files::invalid, job::Control};
use glam::{Mat3, Mat4, Quat};
use serde::Deserialize;
use std::io;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    scene: Option<usize>,
    scenes: Vec<Roots>,
    nodes: Vec<Node>,
    meshes: Vec<Mesh>,
    buffers: Vec<Buffer>,
    buffer_views: Vec<View>,
    accessors: Vec<Accessor>,
    #[serde(default)]
    materials: Vec<Material>,
    #[serde(default)]
    extensions_required: Vec<String>,
}
#[derive(Deserialize)]
struct Roots {
    nodes: Vec<usize>,
}
#[derive(Deserialize)]
struct Node {
    #[serde(default)]
    children: Vec<usize>,
    mesh: Option<usize>,
    matrix: Option<[f32; 16]>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
}
#[derive(Deserialize)]
struct Mesh {
    primitives: Vec<Primitive>,
}
#[derive(Deserialize)]
struct Primitive {
    attributes: Attrs,
    indices: Option<usize>,
    material: Option<usize>,
    mode: Option<u32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
struct Attrs {
    position: usize,
    normal: Option<usize>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Buffer {
    byte_length: u32,
    uri: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    buffer: usize,
    #[serde(default)]
    byte_offset: u32,
    byte_length: u32,
    byte_stride: Option<u32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: u32,
    component_type: u32,
    count: u32,
    #[serde(rename = "type")]
    kind: String,
    sparse: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Material {
    pbr_metallic_roughness: Option<Pbr>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pbr {
    base_color_factor: Option<[f32; 4]>,
}

struct Stream<'a> {
    data: &'a [u8],
    stride: usize,
    count: usize,
    width: usize,
}
impl Stream<'_> {
    fn at(&self, i: usize) -> io::Result<&[u8]> {
        if i >= self.count {
            return Err(malformed());
        }
        let start = i * self.stride;
        self.data
            .get(start..start + self.width)
            .ok_or_else(malformed)
    }
    fn index(&self, i: usize) -> io::Result<usize> {
        let b = self.at(i)?;
        Ok(match self.width {
            1 => b[0] as usize,
            2 => u16::from_le_bytes([b[0], b[1]]) as usize,
            4 => u32::from_le_bytes(b.try_into().map_err(|_| malformed())?) as usize,
            _ => return Err(malformed()),
        })
    }
}
fn stream<'a>(doc: &Document, bin: &'a [u8], id: usize, index: bool) -> io::Result<Stream<'a>> {
    let a = doc.accessors.get(id).ok_or_else(malformed)?;
    let view = doc.buffer_views.get(a.buffer_view).ok_or_else(malformed)?;
    if view.buffer != 0 || a.sparse.is_some() || a.count == 0 || a.count > 3_000_000 {
        return Err(malformed());
    }
    let width = match (index, a.kind.as_str(), a.component_type) {
        (true, "SCALAR", 5121) => 1,
        (true, "SCALAR", 5123) => 2,
        (true, "SCALAR", 5125) => 4,
        (false, "VEC3", 5126) => 12,
        _ => return Err(invalid("Unsupported GLB vertex or index format")),
    };
    let stride = view.byte_stride.unwrap_or(width) as usize;
    if stride < width as usize || stride > 252 {
        return Err(malformed());
    }
    let start = view.byte_offset as usize;
    let data = bin
        .get(start..start + view.byte_length as usize)
        .and_then(|b| b.get(a.byte_offset as usize..))
        .ok_or_else(malformed)?;
    let count = a.count as usize;
    let stream = Stream {
        data,
        count,
        stride,
        width: width as usize,
    };
    stream.at(count - 1)?;
    Ok(stream)
}

fn local(n: &Node) -> io::Result<Mat4> {
    if let Some(m) = &n.matrix {
        return Ok(Mat4::from_cols_array(m));
    }
    let mut rot = Quat::from_array(n.rotation.unwrap_or([0., 0., 0., 1.]));
    if !(0.99..=1.01).contains(&rot.length_squared()) {
        return Err(malformed());
    }
    rot = rot.normalize();
    Ok(Mat4::from_scale_rotation_translation(
        n.scale.unwrap_or([1.; 3]).into(),
        rot,
        n.translation.unwrap_or([0.; 3]).into(),
    ))
}

fn draw(
    doc: &Document,
    bin: &[u8],
    mesh: &Mesh,
    m: Mat4,
    out: &mut Scene,
    ctl: &Control,
) -> io::Result<()> {
    let transform = Mat3::from_mat4(m);
    let determinant = transform.determinant();
    if !determinant.is_finite() || determinant.abs() <= 1e-20 {
        return Err(malformed());
    }
    let normal = transform.inverse().transpose();
    for p in &mesh.primitives {
        ctl.check()?;
        if p.mode.unwrap_or(4) != 4 {
            return Err(invalid("Only GLB triangle lists are supported"));
        }
        let pos = stream(doc, bin, p.attributes.position, false)?;
        let normals = p
            .attributes
            .normal
            .map(|id| stream(doc, bin, id, false))
            .transpose()?;
        let index = p.indices.map(|id| stream(doc, bin, id, true)).transpose()?;
        let factor = p
            .material
            .and_then(|i| doc.materials.get(i))
            .and_then(|m| m.pbr_metallic_roughness.as_ref())
            .and_then(|p| p.base_color_factor);
        let color = factor.map_or(super::DEFAULT, |f| Vec3::from_slice(&f));
        let count = index.as_ref().map_or(pos.count, |v| v.count);
        if count % 3 != 0 {
            return Err(malformed());
        }
        for i in (0..count).step_by(3) {
            ctl.check()?;
            let mut points = [Vec3::ZERO; 3];
            let mut norms = [Vec3::ZERO; 3];
            for j in 0..3 {
                let idx = if let Some(indices) = &index {
                    indices.index(i + j)?
                } else {
                    i + j
                };
                points[j] = m.transform_point3(vec_le(pos.at(idx)?));
                if let Some(n) = &normals {
                    norms[j] = normal * vec_le(n.at(idx)?);
                }
            }
            if determinant < 0. {
                points.swap(1, 2);
                norms.swap(1, 2);
            }
            out.triangle(points, norms, [color; 3])?;
        }
    }
    Ok(())
}

fn word(data: &[u8]) -> io::Result<usize> {
    let bytes = data.get(..4).ok_or_else(malformed)?;
    Ok(u32::from_le_bytes(bytes.try_into().map_err(|_| malformed())?) as usize)
}
fn chunk<'a>(rest: &mut &'a [u8], expected: &[u8]) -> io::Result<&'a [u8]> {
    let len = word(rest)?;
    if rest.get(4..8) != Some(expected) || len % 4 != 0 {
        return Err(malformed());
    }
    let data = rest.get(8..8 + len).ok_or_else(malformed)?;
    *rest = &rest[8 + len..];
    Ok(data)
}
pub(super) fn read(data: &[u8], scene: &mut Scene, ctl: &Control) -> io::Result<()> {
    if data.len() < 12
        || &data[..4] != b"glTF"
        || word(&data[4..])? != 2
        || word(&data[8..])? != data.len()
    {
        return Err(malformed());
    }
    let mut rest = &data[12..];
    let json = chunk(&mut rest, b"JSON")?;
    if json.len() > 4 << 20 {
        return Err(invalid("GLB description exceeds 4 MiB"));
    }
    let doc: Document = serde_json::from_slice(json)?;
    let bin = chunk(&mut rest, b"BIN\0")?;
    if doc.buffers.len() != 1 || doc.buffers[0].uri.is_some() || !doc.extensions_required.is_empty()
    {
        return Err(invalid(
            "Choose a GLB with one embedded buffer and no required extensions",
        ));
    }
    let bin = bin
        .get(..doc.buffers[0].byte_length as usize)
        .ok_or_else(malformed)?;
    let roots = &doc
        .scenes
        .get(doc.scene.unwrap_or(0))
        .ok_or_else(malformed)?
        .nodes;
    let mut visited = vec![false; doc.nodes.len()];
    let mut todo = roots
        .iter()
        .map(|&i| (i, Mat4::IDENTITY))
        .collect::<Vec<_>>();
    while let Some((id, parent)) = todo.pop() {
        ctl.check()?;
        let n = doc.nodes.get(id).ok_or_else(malformed)?;
        if std::mem::replace(&mut visited[id], true) {
            return Err(invalid("Cyclic or shared GLB scene node"));
        }
        let m = parent * local(n)?;
        if !m.is_finite() || m.row(3) != glam::Vec4::W {
            return Err(malformed());
        }
        if let Some(mesh) = n.mesh {
            draw(
                &doc,
                bin,
                doc.meshes.get(mesh).ok_or_else(malformed)?,
                m,
                scene,
                ctl,
            )?;
        }
        todo.extend(n.children.iter().map(|&child| (child, m)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(node: &str, external: bool) -> Vec<u8> {
        let mut data = Vec::from(b"glTF\x02\0\0\0\0\0\0\0".as_slice());
        let desc = r#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],"nodes":[NODE],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"buffers":[{"byteLength":42EXTERNAL}],"bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"type":"VEC3","componentType":5126,"count":3,"bufferView":0},{"type":"SCALAR","componentType":5123,"count":3,"bufferView":1}]}"#;
        let mut json = desc.replace("NODE", node).replace(
            "EXTERNAL",
            if external {
                r#","uri":"file:example""#
            } else {
                ""
            },
        );
        while json.len() % 4 != 0 {
            json.push(' ')
        }
        data.extend((json.len() as u32).to_le_bytes());
        data.extend(b"JSON");
        data.extend(json.as_bytes());
        data.extend(44u32.to_le_bytes());
        data.extend(b"BIN\0");
        for val in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            data.extend(val.to_le_bytes());
        }
        data.extend([0, 0, 1, 0, 2, 0, 0, 0]);
        let len = data.len() as u32;
        data[8..12].copy_from_slice(&len.to_le_bytes());
        data
    }
    #[test]
    fn glb_transforms_indices_cycles_and_bounds() {
        let node = r#"{"mesh":0,"scale":[2,3,1]}"#;
        let mut file_ok = file(node, false);
        let parse = |b: &[u8]| Scene::parse("glb", b, &Control::default());
        assert_eq!(parse(&file_ok).unwrap().dimensions, [2., 3., 0.]);
        assert!(parse(&file(node, true)).is_err());
        assert!(parse(&file(r#"{"children":[0]}"#, false)).is_err());
        let index = file_ok.len() - 4;
        file_ok[index] = 3;
        assert!(parse(&file_ok).is_err());
        for len in 0..file_ok.len() {
            assert!(parse(&file_ok[..len]).is_err())
        }
    }
}
