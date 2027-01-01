pub type Result<T> = std::result::Result<T, AppError>;

/// Every failure the backend can report. The display text is shown to the user as is.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("No project is open.")]
    NoProject,
    #[error("That project is no longer open, so nothing was changed.")]
    StaleProject,
    #[error("“{0}” leads outside the project folder, so it was blocked.")]
    OutsideProject(String),
    #[error("“{0}” is not a valid path inside the project.")]
    InvalidPath(String),
    #[error("{0}")]
    InvalidName(&'static str),
    #[error("{0}")]
    UnsuitableFolder(String),
    #[error("“{0}” was not found. It may have been moved or deleted.")]
    NotFound(String),
    #[error("“{0}” already exists. Choose another name.")]
    AlreadyExists(String),
    #[error("“{0}” changed on disk since it was opened.")]
    Conflict(String),
    #[error("“{0}” is not UTF-8 text, so it can't be edited here without damaging it.")]
    NotText(String),
    #[error("“{0}” is not an image that can be shown here.")]
    NotAnImage(String),
    #[error("“{0}” is not a regular file.")]
    NotAFile(String),
    #[error("“{name}” is larger than {limit_mb} MB, which is too big to open here.")]
    TooLarge { name: String, limit_mb: u64 },
    #[error("Could not {action}: {source}")]
    Io {
        action: String,
        #[source]
        source: std::io::Error,
    },
    #[error("Could not move “{name}” to the trash: {reason}")]
    Trash { name: String, reason: String },
    #[error("{0}")]
    Settings(String),
    #[error("{0}")]
    Compile(String),
    #[error("Something went wrong inside the app, so this was not finished.")]
    Internal,
    #[error("Could not watch the project folder for changes: {0}")]
    Watch(String),
}

impl AppError {
    pub fn io(action: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            action: action.into(),
            source,
        }
    }
}
