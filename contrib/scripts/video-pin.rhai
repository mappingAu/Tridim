// Window-rule predicate. The rule also pins the window in front-left.
// Rhai maps use bracket indexing for foreign maps returned by Rust.
fn matches(app_id, title, role) {
    app_id == "mpv" || app_id == "org.videolan.VLC" || title.contains("Video")
}
