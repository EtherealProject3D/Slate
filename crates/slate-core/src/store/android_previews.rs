//! Local Android cache. Its entries are disposable, are not sync objects and
//! are bound to the current vault, original encrypted object and orientation.
use super::*;

const DIRECTORY: &str = "android-thumbnails-v1";
const MAX_THUMB: usize = 512 * 1024;
const DOMAIN: &[u8] = b"slate-android-preview-v1";

impl LocalVault {
    pub(crate) fn android_preview_command(
        &mut self,
        op: u32,
        id: &str,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        self.vault.session()?;
        if !valid_id(id) {
            return Err(VaultError::InvalidFormat);
        }
        // Missing, damaged, or unwritable previews must not lock the vault.
        match self.android_preview(op, id, data) {
            Err(VaultError::Locked) => Err(VaultError::Locked),
            Err(_) => Ok(Vec::new()),
            output => output,
        }
    }

    fn android_preview(&mut self, op: u32, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        if op == 103 {
            self.remove_android_previews(id);
            return Ok(Vec::new());
        }
        let _guard = if op == 102 {
            Some(self.lock_albums()?)
        } else {
            None
        };
        let filename = format!("{id}.vobj");
        let mut source = self.root.join(&filename);
        let trashed = !source.try_exists()?;
        if trashed {
            source = self.root.join("recently-deleted").join(filename);
        }
        if op == 104 {
            let mut photo = self.photo_read_ticket(id, trashed)?.read()?;
            return Ok(std::mem::take(&mut *photo.bytes));
        }
        let Some((&turns, bytes)) = data.split_first() else {
            return Err(VaultError::InvalidFormat);
        };
        if turns > 3 {
            return Err(VaultError::InvalidFormat);
        }
        let mut prefix = [0; 112];
        File::open(source)?.read_exact(&mut prefix)?;
        self.vault.photo_read_permit(id, &prefix)?;
        let aad = slot_aad(DOMAIN, &prefix);
        let aad = slot_aad(&aad, &[turns]);
        let directory = self.root.join(DIRECTORY);
        let path = directory.join(format!("{id}-{turns}.thumb"));
        let session = self.vault.session()?;
        match op {
            101 => {
                let blob = read_bounded(&path, MAX_THUMB + 40)?;
                let mut plain = open(&session.master, &blob, &aad)?;
                Ok(std::mem::take(&mut *plain))
            }
            102 if !bytes.is_empty() && bytes.len() <= MAX_THUMB => {
                let blob = seal(&session.master, bytes, &aad)?;
                fs::create_dir_all(&directory)?;
                write_cache(&path, &blob)?;
                Ok(Vec::new())
            }
            _ => Err(VaultError::InvalidFormat),
        }
    }

    pub(super) fn remove_android_previews(&self, id: &str) {
        let directory = self.root.join(DIRECTORY);
        if directory.is_dir() {
            for turns in 0..4 {
                let _ = fs::remove_file(directory.join(format!("{id}-{turns}.thumb")));
            }
        }
    }
}
