//! The invented project and programs that the browser demo shows. Every name, size and date is
//! made up. Dates are relative to now, so the demo never looks old.
use super::fs::{Content, Tree};
use super::{HOME, PROJECT};
use crate::clock::{Duration, SystemTime};

const MIB: u64 = 1 << 20;

/// Path inside the project, what it holds, and its age in days.
const TEXT: &[(&str, &str, f32)] = &[
    ("README.md", README, 0.2),
    (
        ".gitignore",
        "target/\nnode_modules/\nweb/dist/\n*.sqlite\n",
        88.,
    ),
    ("Cargo.toml", CARGO, 3.),
    ("src/main.rs", MAIN, 5.),
    ("src/cart.rs", CART, 0.1),
    ("src/checkout.rs", CHECKOUT, 0.1),
    ("src/session.rs", SESSION, 12.),
    ("src/api/orders.rs", ORDERS, 2.),
    ("web/package.json", PACKAGE, 9.),
    ("web/src/cart.ts", CART_TS, 1.),
    ("web/src/checkout.tsx", CHECKOUT_TSX, 0.05),
    ("web/src/theme.css", CSS, 16.),
    ("docs/checkout.md", CHECKOUT_MD, 1.),
    ("docs/release-notes.md", NOTES, 4.),
    ("data/delivery-zones.csv", ZONES, 33.),
];

/// Files that only claim a size in MiB. Seeds repeat for real duplicates.
const CLAIMED: &[(&str, f32, u64, f32)] = &[
    ("assets/product-video.mp4", 46., 1, 21.),
    ("assets/renders/mug-hero.exr", 22., 2, 19.),
    ("assets/renders/mug-side.exr", 17., 3, 19.),
    ("assets/photos/mug-back.raw", 9., 4, 64.),
    ("assets/photos/bowl.raw", 8., 5, 64.),
    ("assets/photos/bowl copy.raw", 8., 5, 63.),
    ("assets/photos/plate.raw", 7., 6, 64.),
    ("data/catalog.sqlite", 27., 7, 0.3),
    ("data/orders-2026.csv.gz", 11., 8, 2.),
    ("data/backup/catalog-monday.sqlite", 12., 9, 41.),
    ("data/backup/catalog-tuesday.sqlite", 12., 9, 40.),
    ("docs/brand-guide.pdf", 6., 10, 120.),
    ("target/debug/storefront", 19., 11, 0.1),
    ("target/debug/incremental/cache.bin", 24., 12, 0.1),
    ("target/debug/deps/libpayments.rlib", 16., 13, 0.1),
    ("target/debug/deps/libcatalog.rlib", 12., 14, 0.1),
    ("target/release/storefront", 14., 15, 6.),
    ("target/release/deps/libpayments.rlib", 18., 16, 6.),
    ("target/release/deps/libcatalog.rlib", 13., 17, 6.),
    ("target/release/deps/libserde.rlib", 6., 18, 6.),
    ("web/dist/bundle.js.map", 2.4, 19, 6.),
    (
        "web/node_modules/typescript/lib/typescript.js.map",
        9.,
        20,
        47.,
    ),
    ("web/node_modules/vite/dist/chunks.bin", 5., 21, 47.),
    ("web/node_modules/react-dom/umd.js.map", 3., 22, 47.),
    ("../.cache/shaders/pipeline-a.bin", 34., 30, 52.),
    ("../.cache/shaders/pipeline-b.bin", 21., 31, 35.),
    ("../.cache/thumbnails/large.db", 18., 32, 26.),
    ("../.cache/packages/index.bin", 63., 33, 9.),
    ("../Downloads/storefront-photos.zip", 88., 34, 66.),
    ("../Downloads/fonts.zip", 4., 35, 90.),
    ("../Pictures/workshop.raw", 24., 36, 210.),
];

/// One invented program. Sizes are in MiB, dates in days before today.
pub(crate) struct App {
    pub name: &'static str,
    pub version: &'static str,
    pub publisher: &'static str,
    pub source: &'static str,
    pub reported: Option<f32>,
    /// What its folder really holds. Missing when there is no folder to measure.
    pub actual: Option<f32>,
    pub first: u32,
    pub updated: Option<u32>,
    pub used: Option<u32>,
}

#[rustfmt::skip]
pub(crate) const APPS: &[App] = &[
    app("Heron Editor", "4.2.1", "Fernhollow Software", "Installer", Some(412.), Some(438.), 340, Some(12), Some(0)),
    app("Marsh Browser", "128.0", "Fernhollow Software", "Installer", Some(236.), Some(1480.), 512, Some(5), Some(0)),
    app("Kiln 3D", "3.6.0", "Blue Kiln Studio", "Installer", Some(1850.), Some(1902.), 205, Some(44), Some(3)),
    app("Copper Photo", "9.1", "Northpond Labs", "Store", Some(1210.), Some(1236.), 401, Some(30), Some(18)),
    app("Reed Notes", "2.14.3", "Reed & Rush", "Store", Some(96.), Some(101.), 290, Some(8), Some(1)),
    app("Slipway Build Tools", "17.2", "Slipway", "Installer", Some(5320.), Some(6890.), 610, Some(61), Some(0)),
    app("Tern Mail", "7.0.5", "Reed & Rush", "Installer", Some(148.), Some(166.), 377, Some(22), Some(2)),
    app("Cattail Video", "12.3", "Northpond Labs", "Installer", Some(2740.), Some(2810.), 158, Some(158), Some(121)),
    app("Puddle Sync", "5.5.0", "Clearwater Tools", "Installer", Some(184.), Some(702.), 466, Some(17), Some(0)),
    app("Otter Runtime 22", "22.11", "Otter Project", "Package", Some(92.), Some(92.), 233, Some(70), None),
    app("Otter Runtime 20", "20.18", "Otter Project", "Package", Some(88.), Some(88.), 498, Some(288), None),
    app("Lantern Database", "16.4", "Lantern Group", "Package", Some(610.), Some(655.), 233, Some(40), Some(6)),
    app("Wharf Containers", "4.36", "Slipway", "Installer", Some(1640.), Some(3120.), 298, Some(26), Some(1)),
    app("Pebble Chat", "1.94", "Pebble", "Store", Some(310.), Some(905.), 420, Some(3), Some(0)),
    app("Driftwood Player", "3.0.21", "Driftwood Project", "Package", Some(141.), Some(141.), 702, Some(390), Some(240)),
    app("Sedge Terminal Fonts", "2.2", "Sedge Type", "Package", Some(18.), Some(18.), 355, None, None),
    app("Osprey Maps", "6.8", "Clearwater Tools", "Store", Some(520.), Some(548.), 188, Some(95), Some(95)),
    app("Moss Backup", "11.0.2", "Moss Systems", "Installer", None, Some(264.), 530, Some(112), Some(9)),
    app("Cypress Office", "2026.4", "Fernhollow Software", "Installer", Some(3480.), Some(3615.), 344, Some(19), Some(4)),
    app("Glass Frog Recorder", "30.2", "Glass Frog Project", "Package", Some(352.), Some(360.), 268, Some(80), Some(33)),
    app("Pike Archive", "24.08", "Pike Project", "Package", Some(6.), Some(6.), 640, Some(101), Some(2)),
    app("Heron Extensions", "4.2.1", "Fernhollow Software", "Installer", None, Some(1130.), 340, Some(12), None),
    app("Skiff Racer", "1.3", "Two Oars Games", "Store", Some(14200.), Some(14880.), 175, Some(130), Some(128)),
    app("Deep Channel", "2.0.7", "Two Oars Games", "Store", Some(38400.), Some(39950.), 92, Some(21), Some(14)),
    app("Tidewater Display Driver", "566.1", "Tidewater Graphics", "Driver", Some(980.), None, 510, Some(27), None),
    app("Levee Firewall Rules", "8.1", "Moss Systems", "Installer", None, None, 530, None, None),
];

#[allow(clippy::too_many_arguments)]
const fn app(
    name: &'static str,
    version: &'static str,
    publisher: &'static str,
    source: &'static str,
    reported: Option<f32>,
    actual: Option<f32>,
    first: u32,
    updated: Option<u32>,
    used: Option<u32>,
) -> App {
    App {
        name,
        version,
        publisher,
        source,
        reported,
        actual,
        first,
        updated,
        used,
    }
}

impl App {
    pub fn folder(&self) -> String {
        format!("/opt/{}", self.name.to_lowercase().replace([' ', '&'], "-"))
    }
}

pub(crate) fn mib(n: f32) -> u64 {
    (f64::from(n) * MIB as f64) as u64
}

fn magic(path: &str) -> &'static [u8] {
    match path.rsplit('.').next().unwrap_or_default() {
        "sqlite" | "db" => b"SQLite format 3\0",
        "mp4" => b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41",
        "pdf" => b"%PDF-1.7\n",
        "gz" => b"\x1f\x8b\x08\0",
        "zip" => b"PK\x03\x04\x14\0\0\0",
        "rlib" => b"!<arch>\n",
        "exr" => b"v/1\x01\x02\0\0\0channels\0",
        "raw" => b"II*\0\x08\0\0\0",
        _ if path.ends_with("/storefront") => b"\x7fELF\x02\x01\x01\0",
        _ => b"\0",
    }
}

pub(super) fn tree() -> Tree {
    let now = SystemTime::now();
    let ago = |days: f32| now - Duration::from_secs((days * 86_400.) as u64);
    let mut tree = Tree::default();
    let claimed = |path: &str, size: f32, seed: u64| Content::Claimed {
        magic: magic(path),
        len: mib(size) + (seed * 977) % 4096,
        seed,
    };
    for &(path, text, days) in TEXT {
        tree.add(
            &format!("{PROJECT}/{path}"),
            Content::Bytes(text.as_bytes().into()),
            ago(days),
        );
    }
    for (path, bytes, days) in [
        (
            "assets/photos/mug-front.png",
            include_bytes!("../../web/assets/mug-front.png").as_slice(),
            0.4,
        ),
        (
            "assets/models/mug.glb",
            include_bytes!("../../web/assets/mug.glb").as_slice(),
            20.,
        ),
    ] {
        tree.add(
            &format!("{PROJECT}/{path}"),
            Content::Bytes(bytes.into()),
            ago(days),
        );
    }
    for &(path, size, seed, days) in CLAIMED {
        let full = match path.strip_prefix("../") {
            Some(rest) => format!("{HOME}/{rest}"),
            None => format!("{PROJECT}/{path}"),
        };
        tree.add(&full, claimed(path, size, seed), ago(days));
    }
    for (i, app) in APPS.iter().enumerate() {
        let Some(size) = app.actual else { continue };
        let dir = app.folder();
        let parts = [
            ("app.bin", 0.22),
            ("resources.pak", 0.48),
            ("lib/core.bin", 0.3),
        ];
        for (j, (name, share)) in parts.into_iter().enumerate() {
            tree.add(
                &format!("{dir}/{name}"),
                claimed(name, size * share, 100 + (i * 10 + j) as u64),
                ago(app.updated.unwrap_or(app.first) as f32),
            );
        }
    }
    tree.add(
        &format!("{HOME}/.local/state/pirogue/lanes/workspace-v1.json"),
        Content::Bytes(lanes().into_bytes().into()),
        now,
    );
    tree
}

/// The saved lanes, in the app's own file format.
fn lanes() -> String {
    let now = crate::lanes::now_ms();
    let minute = 60_000;
    serde_json::json!({"version": 1, "entries": [
        {
            "lane": {
                "key": "checkout", "title": "Checkout redesign", "workspace": "Storefront",
                "client": "claude", "cwd": PROJECT, "session": null, "color": [217, 119, 87],
                "budget": {"millicores": 6000, "memory_mib": 8192, "gpu_pct": null, "vram_mib": null}
            },
            "status": {
                "phase": "closed", "started_ms": now - 190 * minute, "ended_ms": now - 48 * minute,
                "code": null, "pulse": {"signal": "waiting", "progress": 70, "at_ms": now - 50 * minute}
            }
        },
        {
            "lane": {
                "key": "tests", "title": "Test runner", "workspace": "Storefront",
                "client": "codex", "cwd": PROJECT, "session": null, "color": [116, 176, 228],
                "budget": {"millicores": 4000, "memory_mib": 4096, "gpu_pct": null, "vram_mib": null}
            },
            "status": {"phase": "ready", "started_ms": null, "ended_ms": null, "code": null, "pulse": null}
        },
        {
            "lane": {
                "key": "docs", "title": "Release notes", "workspace": "Storefront",
                "client": "piro", "cwd": format!("{PROJECT}/docs"), "session": null, "color": [99, 184, 165],
                "budget": {"millicores": 1000, "memory_mib": 1024, "gpu_pct": null, "vram_mib": null}
            },
            "status": {
                "phase": "exited", "started_ms": now - 75 * minute, "ended_ms": now - 12 * minute,
                "code": 0, "pulse": {"signal": "done", "progress": 100, "at_ms": now - 13 * minute}
            }
        },
        {
            "lane": {
                "key": "shell", "title": "Dev server", "workspace": "Storefront",
                "client": "piro", "cwd": format!("{PROJECT}/web"), "session": null, "color": [239, 165, 92],
                "budget": {"millicores": 2000, "memory_mib": 2048, "gpu_pct": null, "vram_mib": null}
            },
            "status": {"phase": "ready", "started_ms": null, "ended_ms": null, "code": null, "pulse": null}
        }
    ]})
    .to_string()
}

const README: &str = r#"# Storefront

A small shop with a Rust backend and a TypeScript front end.

## Run it

```sh
cargo run --release
npm --prefix web run dev
```

Open `http://localhost:5173` and sign in with the test account.

## Layout

| Folder | What's there |
| --- | --- |
| `src` | API, cart and payment logic |
| `web` | Product pages and checkout |
| `assets` | Photos, a 3D mug and the product video |
| `docs` | Design notes |

## Checkout redesign

- [x] Show the delivery date before payment
- [x] Keep the cart when a session expires
- [ ] Split `cart_total` into items, tax and delivery
- [ ] Measure the new page on a slow connection

> Prices are stored in cents. Convert them only when you display them.
"#;

const CARGO: &str = r#"[package]
name = "storefront"
version = "1.4.0"
edition = "2024"

[dependencies]
catalog = { path = "crates/catalog" }
payments = { path = "crates/payments" }
serde = { version = "1", features = ["derive"] }

[profile.release]
lto = "thin"
"#;

const MAIN: &str = r#"mod api;
mod cart;
mod checkout;
mod session;

fn main() {
    println!("listening on http://localhost:8080");
}
"#;

const CART: &str = r#"//! Cart totals. Every price is in cents.

pub struct Item {
    pub name: String,
    pub price: u64,
    pub quantity: u64,
}

// TODO: split into items, tax and delivery
pub fn cart_total(items: &[Item], delivery: u64) -> u64 {
    items.iter().map(|i| i.price * i.quantity).sum::<u64>() + delivery
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cart_total_includes_delivery() {
        let items = [Item { name: "Mug".into(), price: 1400, quantity: 2 }];
        assert_eq!(cart_total(&items, 500), 3300);
    }

    #[test]
    fn empty_cart_is_free() {
        assert_eq!(cart_total(&[], 0), 0);
    }
}
"#;

const CHECKOUT: &str = r#"use crate::cart::{Item, cart_total};

pub struct Order {
    pub items: Vec<Item>,
    pub delivery: u64,
}

impl Order {
    pub fn amount(&self) -> u64 {
        // TODO: apply discounts before cart_total
        let discount = 0;
        cart_total(&self.items, self.delivery)
    }
}
"#;

const SESSION: &str = r#"use std::time::Duration;

/// A cart outlives the session that filled it.
pub const CART_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub const SESSION_LIFETIME: Duration = Duration::from_secs(2 * 60 * 60);
"#;

const ORDERS: &str = r#"use crate::cart::cart_total;

/// Recalculate on the server. Never trust the amount a browser sends.
pub fn verify(order: &crate::checkout::Order, claimed: u64) -> bool {
    cart_total(&order.items, order.delivery) == claimed
}
"#;

const PACKAGE: &str = r#"{
  "name": "storefront-web",
  "version": "1.4.0",
  "private": true,
  "scripts": {
    "dev": "serve --watch src",
    "build": "bundle src --out dist"
  }
}
"#;

const CART_TS: &str = r#"export interface Item { name: string; price: number; quantity: number }
export interface Cart { items: Item[]; cart_total: number }

// The server sends cart_total in cents.
export const price = (cart: Cart) => (cart.cart_total / 100).toFixed(2);
"#;

const CHECKOUT_TSX: &str = r#"import { Cart, price } from "./cart";

export const Summary = ({ cart, delivery }: { cart: Cart; delivery: string }) => (
  <section className="summary">
    <p>Arrives {delivery}</p>
    <strong>{price(cart)}</strong>
  </section>
);
"#;

const CSS: &str = r#":root {
  --clay: #e27a4e;
  --ink: #26323a;
}

.summary {
  display: grid;
  gap: 0.75rem;
  color: var(--ink);
}
"#;

const CHECKOUT_MD: &str = r#"# Checkout

The page shows the delivery date first, then `cart_total`.

1. The browser sends the cart without prices.
2. The server looks up each price and returns `cart_total`.
3. The customer confirms, and `verify` checks the amount again.

## Still open

- How to show tax for orders outside the delivery zones
- Whether a discount applies before or after delivery
"#;

const NOTES: &str = r#"# Release notes

## 1.4

- Faster product search
- The cart now survives an expired session
- Photos load at the size of the screen

## 1.3

- New product pages for mugs, bowls and plates
- Orders can be exported as CSV
"#;

const ZONES: &str =
    "zone,days,price_cents\nlocal,1,500\nregional,3,900\nnational,5,1400\nremote,9,2600\n";
