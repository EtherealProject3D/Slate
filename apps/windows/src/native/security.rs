use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Preferences {
    pub minutes: u32,
    pub lock_on_minimize: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            minutes: 5,
            lock_on_minimize: true,
        }
    }
}
impl Preferences {
    const OPTIONS: [u32; 8] = [1, 2, 5, 10, 15, 30, 60, 0];
    pub fn load(root: &Path) -> Self {
        let Ok(data) = fs::read_to_string(root.join("security-settings.txt")) else {
            return Self::default();
        };
        let mut lines = data.lines();
        let (Some(a), Some(b), None) = (lines.next(), lines.next(), lines.next()) else {
            return Self::default();
        };
        let Ok(minutes) = a.parse::<u32>() else {
            return Self::default();
        };
        if !Self::OPTIONS.contains(&minutes) {
            return Self::default();
        }
        let lock_on_minimize = match b {
            "true" => true,
            "false" => false,
            _ => return Self::default(),
        };
        Self {
            minutes,
            lock_on_minimize,
        }
    }
    pub fn save(&self, root: &Path) -> io::Result<()> {
        fs::create_dir_all(root)?;
        let path = root.join("security-settings.txt");
        let temp = root.join("security-settings.tmp");
        fs::write(
            &temp,
            format!("{}\n{}\n", self.minutes, self.lock_on_minimize),
        )?;
        fs::rename(&temp, &path).or_else(|_| {
            fs::remove_file(&path)?;
            fs::rename(&temp, &path)
        })
    }
    pub fn cycle_timeout(&mut self) {
        let i = Self::OPTIONS
            .iter()
            .position(|&n| n == self.minutes)
            .unwrap_or(2);
        self.minutes = Self::OPTIONS[(i + 1) % Self::OPTIONS.len()];
    }
    pub fn timeout_label(&self) -> String {
        match self.minutes {
            0 => "Never".into(),
            1 => "1 minute".into(),
            60 => "1 hour".into(),
            n => format!("{n} minutes"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choices_are_valid() {
        let mut p = Preferences::default();
        for _ in 0..8 {
            p.cycle_timeout();
        }
        assert_eq!(p.minutes, 5);
    }
}
