"""Make the demo project's mug: a 3D model and a picture of it. Needs numpy and Pillow.

    python web/assets/generate.py

Both are original work for this repository, so they share its license.
"""
import json
import pathlib
import struct

import numpy as np
from PIL import Image

HERE = pathlib.Path(__file__).parent
CLAY, CREAM = (0.75, 0.21, 0.09), (0.86, 0.72, 0.55)


def grid(points, normals, wrap_u, wrap_v):
    """Triangles over a (u, v) grid of points."""
    nu, nv = points.shape[:2]
    index = np.arange(nu * nv).reshape(nu, nv)
    faces = []
    for i in range(nu if wrap_u else nu - 1):
        for j in range(nv if wrap_v else nv - 1):
            a, b = index[i, j], index[(i + 1) % nu, j]
            c, d = index[(i + 1) % nu, (j + 1) % nv], index[i, (j + 1) % nv]
            faces += [(a, b, c), (a, c, d)]
    return points.reshape(-1, 3), normals.reshape(-1, 3), np.array(faces)


def lathe(profile, sides=56):
    """Turn a (radius, height) outline around the vertical axis."""
    profile = np.array(profile, float)
    step = np.gradient(profile, axis=0)
    slope = np.stack([step[:, 1], -step[:, 0]], 1)
    slope /= np.linalg.norm(slope, axis=1, keepdims=True)
    angle = np.linspace(0, 2 * np.pi, sides, endpoint=False)
    turn = lambda rows: np.stack(
        [np.outer(np.cos(angle), rows[:, 0]), np.tile(rows[:, 1], (sides, 1)), np.outer(np.sin(angle), rows[:, 0])], 2
    )
    points, normals, faces = grid(turn(profile), turn(slope), True, False)
    return points, normals, faces[:, ::-1]


def handle(sides=14, steps=30):
    """A tube along a D-shaped path."""
    t = np.linspace(-1.35, 1.35, steps)
    path = np.stack([0.80 + 0.62 * np.cos(t), 0.95 + 0.52 * np.sin(t), 0 * t], 1)
    along = np.gradient(path, axis=0)
    along /= np.linalg.norm(along, axis=1, keepdims=True)
    out = np.stack([along[:, 1], -along[:, 0], 0 * t], 1)
    side = np.array([0, 0, 1.0])
    angle = np.linspace(0, 2 * np.pi, sides, endpoint=False)
    normals = out[:, None] * np.cos(angle)[None, :, None] + side * np.sin(angle)[None, :, None]
    scale = out[:, None] * 0.085 * np.cos(angle)[None, :, None] + side * 0.14 * np.sin(angle)[None, :, None]
    return grid(path[:, None] + scale, normals, False, True)


def model():
    outer = [(0.0, 0.0), (0.62, 0.0), (0.70, 0.02), (0.75, 0.08), (0.78, 0.2), (0.80, 0.6), (0.80, 1.2), (0.80, 1.62)]
    rim = [(0.80, 1.62), (0.795, 1.67), (0.77, 1.70), (0.74, 1.69), (0.725, 1.64)]
    inner = [(0.725, 1.64), (0.72, 1.2), (0.71, 0.4), (0.66, 0.2), (0.5, 0.12), (0.0, 0.10)]
    parts = [(lathe(outer), CLAY), (lathe(rim), CREAM), (lathe(inner), CREAM), (handle(), CLAY)]
    blob, views, accessors, primitives, materials = b"", [], [], [], []

    def add(data, kind, component, count, extra=None):
        nonlocal blob
        raw = data.tobytes()
        views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": len(raw)})
        blob += raw + b"\0" * (-len(raw) % 4)
        accessors.append({"bufferView": len(views) - 1, "type": kind, "componentType": component, "count": count, **(extra or {})})
        return len(accessors) - 1

    for (points, normals, faces), color in parts:
        points, normals = points.astype("<f4"), normals.astype("<f4")
        span = {"min": points.min(0).tolist(), "max": points.max(0).tolist()}
        primitives.append({
            "attributes": {"POSITION": add(points, "VEC3", 5126, len(points), span), "NORMAL": add(normals, "VEC3", 5126, len(normals))},
            "indices": add(faces.astype("<u2").ravel(), "SCALAR", 5123, faces.size),
            "material": len(materials),
        })
        materials.append({"pbrMetallicRoughness": {"baseColorFactor": [*color, 1]}})
    desc = json.dumps({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": "mug"}],
        "meshes": [{"primitives": primitives}], "materials": materials, "buffers": [{"byteLength": len(blob)}],
        "bufferViews": views, "accessors": accessors,
    }, separators=(",", ":")).encode()
    desc += b" " * (-len(desc) % 4)
    size = 12 + 8 + len(desc) + 8 + len(blob)
    (HERE / "mug.glb").write_bytes(
        struct.pack("<4sII", b"glTF", 2, size) + struct.pack("<I4s", len(desc), b"JSON") + desc + struct.pack("<I4s", len(blob), b"BIN\0") + blob
    )


def distance(p):
    """Signed distance to the mug, and whether the cream inside is nearest."""
    x, y, z = p[..., 0], p[..., 1], p[..., 2]
    r = np.hypot(x, z)
    box = lambda dx, dy: np.minimum(np.maximum(dx, dy), 0) + np.hypot(np.maximum(dx, 0), np.maximum(dy, 0))
    body = box(r - 0.74, np.abs(y - 0.85) - 0.79) - 0.06
    hollow = box(r - 0.62, np.abs(y - 1.4) - 1.18) - 0.10
    cup = np.maximum(body, -hollow)
    ring = np.hypot((x - 0.80) / 0.62, (y - 0.93) / 0.52) - 1
    tube = np.hypot(ring * 0.55, z * 0.62) - 0.085
    grip = np.maximum(tube, 0.70 - r)
    k = 0.06
    h = np.clip(0.5 + 0.5 * (grip - cup) / k, 0, 1)
    return grip * (1 - h) + cup * h - k * h * (1 - h), (-hollow > body - 0.012) & (cup < grip)


def picture(width=900, height=600, over=2):
    w, h = width * over, height * over
    target, eye = np.array([0.22, 0.80, 0]), np.array([0.9, 2.5, 4.9])
    forward = (target - eye) / np.linalg.norm(target - eye)
    right = np.cross(forward, [0, 1, 0]); right /= np.linalg.norm(right)
    up = np.cross(right, forward)
    px, py = np.meshgrid((np.arange(w) + 0.5) / h - w / h / 2, 0.5 - (np.arange(h) + 0.5) / h)
    ray = forward + 0.62 * (px[..., None] * right + py[..., None] * up)
    ray /= np.linalg.norm(ray, axis=-1, keepdims=True)

    def march(start, ray, far, steps=70):
        t = np.full(ray.shape[:-1], 0.02)
        near = np.full(t.shape, 1.0)
        for i in range(steps):
            d = distance(start + ray * t[..., None])[0]
            near = np.minimum(near, np.clip(9 * d / t, 0, 1))
            t = np.where(t < far, t + np.maximum(d, 0.0) * 0.85, t)
        return t, near

    floor = -eye[1] / ray[..., 1]
    floor = np.where(floor > 0, floor, 60)
    t, _ = march(eye, ray, 12)
    hit = (t < 11) & (t < floor)
    at = eye + ray * np.where(hit, t, np.minimum(floor, 60))[..., None]
    e = 0.002
    normal = np.stack([distance(at + np.eye(3)[i] * e)[0] - distance(at - np.eye(3)[i] * e)[0] for i in range(3)], -1)
    normal /= np.maximum(np.linalg.norm(normal, axis=-1, keepdims=True), 1e-9)
    normal = np.where(hit[..., None], normal, [0, 1, 0])
    light = np.array([-0.55, 0.72, 0.45]); light /= np.linalg.norm(light)
    _, shade = march(at + normal * 0.02, np.broadcast_to(light, at.shape), 6, 45)
    diffuse = np.clip(normal @ light, 0, 1) * shade
    inside = distance(at)[1]
    ground = np.array([0.20, 0.27, 0.32]) * (1.1 - 0.10 * np.clip(np.linalg.norm(at - target, axis=-1), 0, 9))[..., None]
    base = np.where(hit[..., None], np.where(inside[..., None], CREAM, CLAY), ground)
    half = light - ray; half /= np.linalg.norm(half, axis=-1, keepdims=True)
    shine = np.clip((normal * half).sum(-1), 0, 1) ** 60 * 0.35 * shade * hit
    close = np.where(hit, 1, np.clip(np.hypot(at[..., 0], at[..., 2]) / 1.5, 0.45, 1))
    ambient = (0.28 + 0.16 * normal[..., 1]) * close
    color = base * (ambient + 1.05 * diffuse)[..., None] + shine[..., None]
    color = np.clip(color, 0, 1) ** (1 / 2.2)
    color = color.reshape(height, over, width, over, 3).mean((1, 3))
    noise = np.random.default_rng(1).uniform(-0.4, 0.4, color.shape)
    image = Image.fromarray((color * 255 + 0.5 + noise).clip(0, 255).astype("u1"))
    image.quantize(255, kmeans=3).save(HERE / "mug-front.png", optimize=True)


model()
picture()
for name in ("mug.glb", "mug-front.png"):
    print(name, (HERE / name).stat().st_size)
