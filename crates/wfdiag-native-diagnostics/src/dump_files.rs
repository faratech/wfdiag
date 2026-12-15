//! Discovery shared by the diagnostic and the explicit copy action.
//! A missing directory is different from an unreadable inventory.
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};

pub(crate) struct Inventory {
    pub directory: PathBuf,
    pub files: Vec<DirEntry>,
}

pub(crate) fn inventory(windows: &Path) -> io::Result<Option<Inventory>> {
    let directory = windows.join("Minidump");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !directory.try_exists()? => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dmp"))
            && entry.file_type()?.is_file()
        {
            files.push(entry);
        }
    }
    Ok(Some(Inventory { directory, files }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_location_mixed_case_names_and_directory_failures() {
        let root = std::env::temp_dir().join(format!("wfdiag-dumps-{}", uuid::Uuid::new_v4()));
        let folder = root.join("Minidump");
        fs::create_dir(&root).unwrap();
        assert!(inventory(&root).unwrap().is_none());
        fs::create_dir(&folder).unwrap();
        assert_eq!(inventory(&root).unwrap().unwrap().files.len(), 0);
        for name in ["a.dmp", "b.DMP", "c.DmP", "d.dmp.txt", "e"] {
            fs::write(folder.join(name), []).unwrap();
        }
        fs::create_dir(folder.join("folder.dmp")).unwrap();
        let found = inventory(&root).unwrap().unwrap();
        assert_eq!(found.directory, folder);
        let mut names: Vec<_> = found.files.into_iter().map(|f| f.file_name()).collect();
        names.sort();
        assert_eq!(names, ["a.dmp", "b.DMP", "c.DmP"]);
        fs::remove_dir_all(&folder).unwrap();
        fs::write(&folder, []).unwrap();
        assert!(inventory(&root).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
