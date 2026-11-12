use thiserror::Error;

#[derive(Debug, Error)]
pub enum WaylandError {
    #[error("I/O error: {0}")]
    Io(String),
    #[error("socket error: {0}")]
    Socket(String),
    #[error("display error: {0}")]
    Display(String),
    #[error("unsupported buffer: {0}")]
    Buffer(String),
}
