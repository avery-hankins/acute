use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Shape, Vec2, epaint::Vertex, pos2, vec2};

// Temporary slop geometry:

/// Heart outline fitted inside `rect`, plus an interior point that can see
/// every edge (which is what makes the triangle fan in `fill` valid).
pub fn heart(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const N: usize = 160;
    // Extents of the curve below, with y pointing down.
    const WIDTH: f32 = 32.0;
    const TOP: f32 = -11.93;
    const BOTTOM: f32 = 17.0;

    let scale = (rect.width() / WIDTH).min(rect.height() / (BOTTOM - TOP));
    let center = pos2(
        rect.center().x,
        rect.center().y - scale * (TOP + BOTTOM) / 2.0,
    );

    let outline = (0..N)
        .map(|i| {
            let t = i as f32 / N as f32 * std::f32::consts::TAU;
            let x = 16.0 * t.sin().powi(3);
            let y =
                13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
            center + vec2(x, -y) * scale
        })
        .collect();

    (center, outline)
}

pub fn rectangle(rect: Rect) -> (Pos2, Vec<Pos2>) {
    let outline = vec![
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    (rect.center(), outline)
}

/// Largest circle centered in `rect`.
pub fn circle(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const N: usize = 96;
    let center = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;

    let outline = (0..N)
        .map(|i| {
            let t = i as f32 / N as f32 * std::f32::consts::TAU;
            center + vec2(t.cos(), t.sin()) * r
        })
        .collect();

    (center, outline)
}

/// Five-pointed star, point up, inscribed in the largest circle centered in `rect`.
pub fn star(rect: Rect) -> (Pos2, Vec<Pos2>) {
    const POINTS: usize = 5;
    // Inner/outer radius ratio of a regular pentagram.
    const INNER: f32 = 0.382;

    let center = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;

    let outline = (0..2 * POINTS)
        .map(|i| {
            let t = i as f32 / (2 * POINTS) as f32 * std::f32::consts::TAU;
            let radius = if i % 2 == 0 { r } else { r * INNER };
            // Start at the top (−y is up in screen space).
            center + vec2(t.sin(), -t.cos()) * radius
        })
        .collect();

    (center, outline)
}

/// Triangle fan like `fill`, with the texture mapped to cover the shape's
/// bounding box while preserving its aspect ratio.
pub fn textured(center: Pos2, outline: &[Pos2], tex: egui::TextureId, tex_size: Vec2) -> Shape {
    let bounds = Rect::from_points(outline);
    let scale = (bounds.width() / tex_size.x).max(bounds.height() / tex_size.y);
    let img = Rect::from_center_size(bounds.center(), tex_size * scale);

    let uv = |p: Pos2| {
        let t = (p - img.min) / img.size();
        pos2(1.0 - t.x, t.y)
    };

    let mut mesh = Mesh::with_texture(tex);
    for p in std::iter::once(center).chain(outline.iter().copied()) {
        mesh.vertices.push(Vertex {
            pos: p,
            uv: uv(p),
            color: Color32::WHITE,
        });
    }
    let n = outline.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    Shape::mesh(mesh)
}

/// Even-odd point-in-polygon test.
pub fn contains(outline: &[Pos2], p: Pos2) -> bool {
    let mut inside = false;
    let mut a = outline[outline.len() - 1];
    for &b in outline {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        a = b;
    }
    inside
}
