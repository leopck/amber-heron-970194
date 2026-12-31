//! Pictures of the app's own window for documentation and review, rendered by gpui from the window's last frame.
//! Nothing outside the window is read.

use std::path::{Path, PathBuf};

use gpui::Window;

#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[cfg_attr(feature = "window-pictures", expect(dead_code, reason = "only builds without window pictures fail this way"))]
    #[error("this build cannot save window pictures; build with `--features window-pictures`")]
    NotBuiltIn,
    #[cfg_attr(not(feature = "window-pictures"), expect(dead_code, reason = "only built-in window pictures fail this way"))]
    #[error("rendering the window: {0}")]
    Render(String),
    #[cfg_attr(not(feature = "window-pictures"), expect(dead_code, reason = "only built-in window pictures fail this way"))]
    #[error("writing {path}: {message}")]
    Write { path: PathBuf, message: String },
}

/// Where window pictures go, if they were asked for.
#[derive(Clone, Debug, Default)]
pub struct Pictures {
    dir: Option<PathBuf>,
}

impl Pictures {
    pub fn into_dir(dir: PathBuf) -> Self {
        Self { dir: Some(dir) }
    }

    /// Saves the window as `<dir>/<name>.png` when pictures were asked for.
    pub fn save(&self, window: &Window, name: &str) -> Result<(), PictureError> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let path = dir.join(format!("{name}.png"));
        render(window, &path)?;
        println!("saved {}", path.display());
        Ok(())
    }
}

#[cfg(feature = "window-pictures")]
fn render(window: &Window, path: &Path) -> Result<(), PictureError> {
    let image = window.render_to_image().map_err(|e| PictureError::Render(format!("{e:#}")))?;
    image.save(path).map_err(|e| PictureError::Write { path: path.to_owned(), message: e.to_string() })
}

#[cfg(not(feature = "window-pictures"))]
fn render(_: &Window, _: &Path) -> Result<(), PictureError> {
    Err(PictureError::NotBuiltIn)
}
