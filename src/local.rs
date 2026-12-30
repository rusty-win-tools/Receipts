use anyhow::{Context as _, Result, bail, ensure};
use pulse_ui::{Latest, Palette, egui::*};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{BufReader, ErrorKind, Write},
    path::{Component, Path, Prefix},
    sync::Arc,
    thread,
};

pub fn local_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && matches!(path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
        "Choose a file on a local drive, not a network share"
    );
    Ok(())
}

pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file)).map_err(|_| {
            anyhow::anyhow!(
                "Cannot read the saved data. It is damaged or has an unsupported format."
            )
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).context("Cannot open the saved data"),
    }
}

pub fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value).context("Cannot prepare local data")?;
    pulse_ui::save(path, bytes)
        .context("Cannot save. Changes were not applied; check disk space and permissions")
}

pub fn export(
    path: &Path,
    write: impl FnOnce(&mut csv::Writer<Vec<u8>>) -> Result<()>,
) -> Result<()> {
    local_path(path)?;
    let mut csv = csv::Writer::from_writer(Vec::new());
    write(&mut csv)?;
    let bytes = csv
        .into_inner()
        .map_err(|_| anyhow::anyhow!("Cannot prepare the CSV"))?;
    let mut file = match File::create_new(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            bail!("Export needs a new filename. No file was replaced.")
        }
        Err(err) => return Err(err).context("Cannot create the export"),
    };
    if let Err(err) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err).context("Cannot finish the export");
    }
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

pub struct Worker<T> {
    slot: Arc<Latest<Result<T>>>,
    status: Option<&'static str>,
    pub error: Option<String>,
}

impl<T: Send + 'static> Worker<T> {
    pub fn new(ctx: &Context) -> Self {
        Self {
            slot: Latest::new(ctx),
            status: None,
            error: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.status.is_some()
    }

    pub fn start(
        &mut self,
        label: &'static str,
        task: impl FnOnce() -> Result<T> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.error = None;
        let slot = self.slot.clone();
        match thread::Builder::new().spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                .unwrap_or_else(|_| {
                    Err(anyhow::anyhow!(
                        "Operation interrupted. Check your data and try again."
                    ))
                });
            slot.post(result);
        }) {
            Ok(_) => self.status = Some(label),
            Err(e) => self.error = Some(format!("Cannot start operation: {e}")),
        }
    }

    pub fn take(&mut self) -> Option<T> {
        let result = self.slot.take()?;
        self.status = None;
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                None
            }
        }
    }

    pub fn banner(&mut self, ui: &mut Ui, t: Palette) {
        if let Some(label) = self.status {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(label);
            });
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
            }
            ui.disable();
        } else if let Some(err) = &self.error {
            let mut dismiss = false;
            ui.horizontal(|ui| {
                dismiss = ui.small_button("Dismiss").clicked();
                ui.colored_label(t.danger, err);
            });
            if dismiss {
                self.error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replace_round_trip_reject_damage_and_never_overwrite_export() -> Result<()> {
        let dir = PathBuf::from(format!(".storage-fixture-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let fixture = Fixture(dir);
        let path = fixture.0.join("example.json");
        assert!(load::<Vec<i64>>(&path)?.is_empty());
        save(&path, &vec![100_i64])?;
        save(&path, &vec![101_i64, -35])?;
        assert_eq!(load::<Vec<i64>>(&path)?, vec![101, -35]);
        fs::write(&path, b"{")?;
        assert!(load::<Vec<i64>>(&path).is_err());
        let csv = std::env::current_dir()?
            .join(&fixture.0)
            .join("example.csv");
        export(&csv, |out| Ok(out.write_record(["Test", "-0.35"])?))?;
        assert!(export(&csv, |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(csv)?, "Test,-0.35\n");
        Ok(())
    }
}
