use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf, Prefix},
};

const SIZE_LIMIT: usize = 256 * 1024 * 1024;

pub fn local_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && !path.components().any(|c| c == Component::ParentDir)
            && path.to_str().is_some_and(|s| s.len() <= 4096
                && !s[2..].contains(':')
                && !s.chars().any(char::is_control)),
        "Choose a file on a local drive"
    );
    Ok(())
}

pub fn safe_text(text: &str) -> String {
    if text
        .trim_start()
        .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        || text.starts_with(['\t', '\r', '\n'])
    {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Cannot open saved data"),
    };
    let mut bytes = vec![];
    file.take(SIZE_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= SIZE_LIMIT, "Profile exceeds 256 MiB");
    Ok(Some(bytes))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path).context("Choose a writable folder and a new filename")?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error).context("Could not finish writing the file");
    }
    Ok(())
}

pub fn export(
    path: &Path,
    write: impl FnOnce(&mut csv::Writer<Vec<u8>>) -> Result<()>,
) -> Result<()> {
    local_path(path)?;
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("csv")),
        "Choose a CSV filename"
    );
    let mut writer = csv::Writer::from_writer(Vec::new());
    write(&mut writer)?;
    write_new(path, &writer.into_inner()?)
}

pub struct Profile {
    path: PathBuf,
    saved: Option<Vec<u8>>,
}

impl Profile {
    pub fn open<T: DeserializeOwned + Default>(path: PathBuf) -> Result<(Self, T)> {
        let saved = read(&path)?;
        let data = match &saved {
            Some(bytes) => serde_json::from_slice(bytes)
                .context("The saved profile is unreadable. No changes were applied")?,
            None => T::default(),
        };
        Ok((Self { path, saved }, data))
    }

    pub fn save(&mut self, data: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(data)?;
        ensure!(bytes.len() <= SIZE_LIMIT, "Profile would exceed 256 MiB");
        // Serialize cooperating windows and reject stale snapshots instead of losing edits.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_added_extension("lock"))?;
        lock.try_lock()
            .context("Another window is saving. Try again")?;
        ensure!(
            read(&self.path)? == self.saved,
            "Saved data changed in another window. Reopen the preview"
        );
        let draft = self
            .path
            .with_added_extension(format!("{}-pending", std::process::id()));
        write_new(&draft, &bytes)?;
        if let Err(error) = fs::rename(&draft, &self.path) {
            let _ = fs::remove_file(draft);
            return Err(error).context("Could not save. No changes were applied");
        }
        self.saved = Some(bytes);
        Ok(())
    }
}
