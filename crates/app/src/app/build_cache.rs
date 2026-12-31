//! Raden "Rust build cache" i Settings. Cachen rensas bara när användaren har bekräftat.

use super::*;
use sc_adapters::Cleared;
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct BuildCacheUi {
    /// Mappen som mäts och rensas. Bara den riktiga appen sätter den, så att tester och
    /// skärmbilder aldrig rör den riktiga cachen.
    pub root: Option<PathBuf>,
    /// En mätning eller rensning pågår i en annan tråd.
    busy: bool,
}

impl App {
    /// Räknar storleken i bakgrunden; en stor cache tar flera sekunder.
    pub fn measure_build_cache(&mut self) {
        if self.build_cache.busy {
            return;
        }
        self.window.set_build_cache_result(Default::default());
        let Some(root) = self.build_cache.root.clone() else {
            self.show_build_cache(None);
            return;
        };
        self.start_build_cache_job("Calculating the size…");
        std::thread::spawn(move || {
            let size = sc_adapters::shared_targets_size(&root);
            post(move |a| a.show_build_cache(size));
        });
    }

    /// Bekräftelsedialogens knapp.
    pub fn clear_build_cache(&mut self) {
        let Some(root) = self.build_cache.root.clone() else {
            return;
        };
        if self.build_cache.busy {
            return;
        }
        self.window.set_build_cache_result(Default::default());
        self.start_build_cache_job("Clearing…");
        std::thread::spawn(move || {
            let cleared = sc_adapters::clear_shared_targets_in(&root);
            let size = sc_adapters::shared_targets_size(&root);
            post(move |a| a.build_cache_cleared(cleared, size));
        });
    }

    fn start_build_cache_job(&mut self, text: &str) {
        self.build_cache.busy = true;
        self.window.set_build_cache_busy(true);
        self.window.set_build_cache_can_clear(false);
        self.window.set_build_cache_text(text.into());
    }

    pub(crate) fn show_build_cache(&mut self, size: Option<u64>) {
        self.build_cache.busy = false;
        self.window.set_build_cache_busy(false);
        self.window.set_build_cache_can_clear(size.is_some());
        self.window.set_build_cache_text(size_text(size).into());
    }

    pub(crate) fn build_cache_cleared(&mut self, cleared: Cleared, size: Option<u64>) {
        self.show_build_cache(size);
        self.window
            .set_build_cache_result(cleared_text(cleared).into());
    }
}

fn size_text(size: Option<u64>) -> String {
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    match size {
        None => "Nothing to clear.".into(),
        Some(b) if b >= GB => format!("About {:.1} GB", b as f64 / GB as f64),
        Some(b) if b >= MB => format!("About {} MB", b / MB),
        Some(_) => "Less than 1 MB".into(),
    }
}

fn cleared_text(c: Cleared) -> String {
    let folders = |n: usize| match n {
        1 => "1 build folder".to_string(),
        n => format!("{n} build folders"),
    };
    let mut parts = Vec::new();
    if c.removed > 0 {
        parts.push(format!("Removed {}.", folders(c.removed)));
    }
    if c.in_use > 0 {
        parts.push(format!("Skipped {} in use.", folders(c.in_use)));
    }
    if c.failed > 0 {
        parts.push(format!("Could not remove all of {}.", folders(c.failed)));
    }
    if parts.is_empty() {
        "There was nothing to clear.".into()
    } else {
        parts.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_results_read_well() {
        assert_eq!(size_text(None), "Nothing to clear.");
        assert_eq!(size_text(Some(0)), "Less than 1 MB");
        assert_eq!(size_text(Some(5 << 20)), "About 5 MB");
        assert_eq!(size_text(Some(3 << 29)), "About 1.5 GB");
        let cleared = |removed, in_use, failed| {
            cleared_text(Cleared {
                removed,
                in_use,
                failed,
            })
        };
        assert_eq!(cleared(0, 0, 0), "There was nothing to clear.");
        assert_eq!(cleared(1, 0, 0), "Removed 1 build folder.");
        assert_eq!(
            cleared(2, 1, 1),
            "Removed 2 build folders. Skipped 1 build folder in use. \
             Could not remove all of 1 build folder."
        );
    }
}
