// Arbitrary layout hook: `fn layout(items)` must return one map per item with
// id, x, y, z and optional yaw/pitch/scale. This is the same arc-wall formula
// used by the built-in layout, exposed so users can fork it.
fn layout(items) {
    let out = [];
    let n = items.len();
    let radius = 3.0;
    let elevation = 1.55;
    let span = 124.0 * 3.141592653589793 / 180.0;
    for i in 0..n {
        let item = items[i];
        let t = if n <= 1 { 0.5 } else { i / (n - 1) };
        let angle = -span * 0.5 + span * t;
        out.push(#{
            id: item["id"],
            x: angle.sin() * radius,
            y: elevation,
            z: -angle.cos() * radius,
            yaw: -angle,
            pitch: 0.0,
            scale: 1.0
        });
    }
    out
}
