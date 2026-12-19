//! Host-neutral export destination policy.
//!
//! Both shipping shells answer the same three questions before a report is
//! written: what should the suggested filename be, which directories may a
//! user save into, and does the chosen filename belong to this application?
//! The answers are pure path arithmetic, so they live here rather than beside
//! either shell's native file dialog.
//!
//! Resolving the *current user's* Documents/Desktop/Downloads/app-data folders
//! is deliberately left to the host (the `WinUI` shell uses cached
//! `SHGetKnownFolderPath` results; the Tauri shell uses `dirs`). A host hands
//! the resolved folders to [`ExportPathPolicy::for_user_folders`] and every
//! rule below is shared.
//!
//! File and package delivery also check that the files found at review time are
//! still the ones the user chose to replace.

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::renderer::ReportFormat;

const REPORT_PREFIX: &str = "wf-diagnostics-";

/// The application's report extensions, lowercase and dot-prefixed.
const REPORT_EXTENSIONS: [&str; 3] = [".txt", ".html", ".json"];

/// UTC calendar date used by Store 2.5.8's ISO-date filename convention.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExportUtcDate {
    year: u16,
    month: u16,
    day: u16,
}

/// UTC timestamp used by Store 2.5.8's support-package filename convention
/// (`Date.toISOString().replace(/[:.]/g, '-')`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExportUtcTimestamp {
    date: ExportUtcDate,
    hour: u16,
    minute: u16,
    second: u16,
    millisecond: u16,
}

/// The only two ways a caller-supplied instant can be rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportTimeError {
    Date {
        year: u16,
        month: u16,
        day: u16,
    },
    Time {
        hour: u16,
        minute: u16,
        second: u16,
        millisecond: u16,
    },
}

impl fmt::Display for ExportTimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date { year, month, day } => {
                write!(
                    formatter,
                    "invalid UTC export date {year:04}-{month:02}-{day:02}"
                )
            }
            Self::Time {
                hour,
                minute,
                second,
                millisecond,
            } => write!(
                formatter,
                "invalid UTC export time {hour:02}:{minute:02}:{second:02}.{millisecond:03}"
            ),
        }
    }
}

impl Error for ExportTimeError {}

impl ExportUtcTimestamp {
    /// Construct a validated UTC timestamp.
    ///
    /// # Errors
    /// Returns [`ExportTimeError`] when the date is not a real Gregorian date
    /// or a time component is out of range.
    pub fn new(
        year: u16,
        month: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millisecond: u16,
    ) -> Result<Self, ExportTimeError> {
        let date = ExportUtcDate::new(year, month, day)?;
        if hour > 23 || minute > 59 || second > 59 || millisecond > 999 {
            return Err(ExportTimeError::Time {
                hour,
                minute,
                second,
                millisecond,
            });
        }
        Ok(Self {
            date,
            hour,
            minute,
            second,
            millisecond,
        })
    }

    #[must_use]
    pub const fn date(&self) -> ExportUtcDate {
        self.date
    }
}

impl ExportUtcDate {
    /// Construct a validated Gregorian calendar date.
    ///
    /// # Errors
    /// Returns [`ExportTimeError::Date`] for a year of zero, an unknown month,
    /// or a day outside that month (leap years included).
    pub fn new(year: u16, month: u16, day: u16) -> Result<Self, ExportTimeError> {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let maximum_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => 0,
        };
        if year == 0 || day == 0 || day > maximum_day {
            return Err(ExportTimeError::Date { year, month, day });
        }
        Ok(Self { year, month, day })
    }
}

/// Stable file-dialog filter metadata for one shipping report format.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExportFilterSpec {
    pub display_name: &'static str,
    pub pattern: &'static str,
    pub extension: &'static str,
}

/// Return the exact single-format filter used for a report export.
#[must_use]
pub const fn export_filter_spec(format: ReportFormat) -> ExportFilterSpec {
    match format {
        ReportFormat::Json => ExportFilterSpec {
            display_name: "JSON",
            pattern: "*.json",
            extension: "json",
        },
        ReportFormat::Text => ExportFilterSpec {
            display_name: "TXT",
            pattern: "*.txt",
            extension: "txt",
        },
        ReportFormat::Html => ExportFilterSpec {
            display_name: "HTML",
            pattern: "*.html",
            extension: "html",
        },
    }
}

/// Store 2.5.8-compatible suggested filename (`Date.toISOString()` date).
#[must_use]
pub fn suggested_export_filename(format: ReportFormat, date: ExportUtcDate) -> String {
    format!(
        "{REPORT_PREFIX}{:04}-{:02}-{:02}.{}",
        date.year,
        date.month,
        date.day,
        export_filter_spec(format).extension
    )
}

/// Store 2.5.8-compatible support-package JSON filename.
#[must_use]
pub fn suggested_support_package_filename(timestamp: ExportUtcTimestamp) -> String {
    format!(
        "support-package-{:04}-{:02}-{:02}T{:02}-{:02}-{:02}-{:03}Z.json",
        timestamp.date.year,
        timestamp.date.month,
        timestamp.date.day,
        timestamp.hour,
        timestamp.minute,
        timestamp.second,
        timestamp.millisecond,
    )
}

/// Why one destination was refused.
///
/// The variants are deliberately fine-grained: each shell renders its own
/// user-facing wording, and the Tauri command surface maps a missing parent
/// directory onto a distinct wire error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExportPathErrorKind {
    NotAbsolute,
    NoParent,
    ParentMissing,
    NoFilename,
    Canonicalize(String),
    /// The filename must end in the one extension for the requested format.
    ExtensionMismatch {
        expected: &'static str,
    },
    /// The filename must end in one of the application's report extensions.
    NotAReportExtension,
    OutsideAllowedRoots,
    TempFilenameNotAllowed,
    /// The application's own data folder holds its settings and other
    /// state, so only a report filename may be written there.
    ApplicationDataFilenameNotAllowed,
    FilenameContainsPath,
    FilenameMissing,
    NotUnicode,
    NotJsonSupportPackageBase,
    PackageChanged,
}

impl fmt::Display for ExportPathErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAbsolute => formatter.write_str("the selected destination is not absolute"),
            Self::NoParent => {
                formatter.write_str("the selected destination has no parent directory")
            }
            Self::ParentMissing => {
                formatter.write_str("the selected parent directory does not exist")
            }
            Self::NoFilename => formatter.write_str("the selected destination has no filename"),
            Self::Canonicalize(reason) => formatter.write_str(reason),
            Self::ExtensionMismatch { expected } => {
                write!(formatter, "the filename must end in .{expected}")
            }
            Self::NotAReportExtension => {
                formatter.write_str("filename must end in .txt, .html, or .json")
            }
            Self::OutsideAllowedRoots => formatter
                .write_str("choose Documents, Desktop, Downloads, application data, or Temp"),
            Self::TempFilenameNotAllowed => formatter
                .write_str("Temp exports must use a WindowsForum Diagnostics report filename"),
            Self::ApplicationDataFilenameNotAllowed => formatter.write_str(
                "exports in the application's own folder must use a WindowsForum Diagnostics report filename",
            ),
            Self::FilenameContainsPath => formatter.write_str("filename must not contain a path"),
            Self::FilenameMissing => formatter.write_str("filename is required"),
            Self::NotUnicode => formatter.write_str("the destination is not valid Unicode"),
            Self::NotJsonSupportPackageBase => {
                formatter.write_str("a support package must be based on a JSON destination")
            }
            Self::PackageChanged => formatter.write_str(
                "The export destination changed or is unavailable. Review the files again.",
            ),
        }
    }
}

/// A refused destination together with the path that was checked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportPathError {
    path: PathBuf,
    kind: ExportPathErrorKind,
}

impl ExportPathError {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, kind: ExportPathErrorKind) -> Self {
        Self {
            path: path.into(),
            kind,
        }
    }

    /// The path that was actually checked, which may be the canonical form of
    /// the caller's original string.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn kind(&self) -> &ExportPathErrorKind {
        &self.kind
    }
}

impl fmt::Display for ExportPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.kind, formatter)
    }
}

impl Error for ExportPathError {}

/// The canonical destination and the version shown for replacement, if any.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedExportPath {
    path: PathBuf,
    format: ReportFormat,
    replacements: Option<ExportReplacements>,
}

impl ValidatedExportPath {
    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn format(&self) -> ReportFormat {
        self.format
    }

    #[must_use]
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    #[must_use]
    pub const fn replacements(&self) -> Option<&ExportReplacements> {
        self.replacements.as_ref()
    }

    /// # Errors
    /// Refuse a changed file, a late collision, or a destination outside the policy.
    pub fn revalidate_with(&self, policy: &ExportPathPolicy) -> Result<Self, ExportPathError> {
        verify_destination(&self.path, self.format, policy, self.replacements())?;
        Ok(self.clone())
    }

    /// Deliver the exact preview bytes on the file worker.
    ///
    /// # Errors
    /// Refuse stale approvals, cancellation and any failed file operation.
    pub fn write_report(
        &self,
        policy: &ExportPathPolicy,
        approved: Option<&ExportReplacements>,
        content: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), String> {
        write_reviewed(
            policy,
            self.replacements(),
            approved,
            [(&self.path, self.format, content)],
            cancelled,
        )
    }
}

/// Three independently validated destinations produced from the selected
/// support-package JSON base path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedSupportPackagePaths {
    pub json: PathBuf,
    pub text: PathBuf,
    pub html: PathBuf,
    replacements: Option<ExportReplacements>,
}

/// Only the preview that listed these files can approve their replacement.
#[derive(Clone, Debug)]
pub struct ExportReplacements(Arc<[(PathBuf, ReviewedFile)]>);

#[derive(Debug)]
struct ReviewedFile {
    stamp: FileStamp,
    content: u64,
}

impl ReviewedFile {
    fn matches(&self, file: &mut fs::File) -> bool {
        file.metadata()
            .and_then(|m| FileStamp::read(&m))
            .is_ok_and(|stamp| stamp == self.stamp)
            && content_version(file, self.stamp.bytes).is_ok_and(|version| version == self.content)
    }
}

// Modification times on removable drives may be too coarse to tell two
// equal-length edits apart. Read in bounded chunks on the picker/file worker.
fn content_version(file: &mut fs::File, bytes: u64) -> io::Result<u64> {
    use std::hash::{DefaultHasher, Hasher};
    let mut version = DefaultHasher::new();
    let mut buffer = [0_u8; 8192];
    let mut left = bytes;
    while left > 0 {
        let len = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
        file.read_exact(&mut buffer[..len])?;
        version.write(&buffer[..len]);
        left -= len as u64;
    }
    file.rewind()?;
    Ok(version.finish())
}

/// The original name for support-package callers.
pub type PackageReplacements = ExportReplacements;

impl PartialEq for ExportReplacements {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ExportReplacements {}

impl ExportReplacements {
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(|(path, _)| path.as_path())
    }

    fn expected(&self, path: &Path) -> Option<&ReviewedFile> {
        self.0
            .iter()
            .find_map(|(p, stamp)| (p == path).then_some(stamp))
    }

    fn review<'a>(
        paths: impl IntoIterator<Item = &'a Path>,
    ) -> Result<Option<Self>, ExportPathError> {
        let mut existing = Vec::new();
        for path in paths {
            if let Some(stamp) = file_stamp(path)? {
                let content = fs::File::open(path)
                    .and_then(|mut f| content_version(&mut f, stamp.bytes))
                    .map_err(|_| ExportPathError::new(path, ExportPathErrorKind::PackageChanged))?;
                existing.push((path.to_owned(), ReviewedFile { stamp, content }));
            }
        }
        Ok((!existing.is_empty()).then(|| Self(existing.into())))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileStamp {
    bytes: u64,
    modified: std::time::SystemTime,
    created: Option<std::time::SystemTime>,
}

impl FileStamp {
    fn read(metadata: &fs::Metadata) -> io::Result<Self> {
        if !metadata.is_file() {
            return Err(io::Error::other("Expected a regular report file"));
        }
        Ok(Self {
            bytes: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
        })
    }
}

fn file_stamp(path: &Path) -> Result<Option<FileStamp>, ExportPathError> {
    let changed = || ExportPathError::new(path, ExportPathErrorKind::PackageChanged);
    match fs::symlink_metadata(path) {
        Ok(metadata) => FileStamp::read(&metadata).map(Some).map_err(|_| changed()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(changed()),
    }
}

fn check_destination<'a>(
    path: &Path,
    format: ReportFormat,
    policy: &ExportPathPolicy,
    reviewed: Option<&'a ExportReplacements>,
) -> Result<Option<&'a ReviewedFile>, ExportPathError> {
    let current =
        validate_report_path_with_policy(path, ExportExtensionRule::Format(format), policy)?;
    let expected = reviewed.and_then(|review| review.expected(path));
    if current != path || file_stamp(path)?.as_ref() != expected.map(|file| &file.stamp) {
        return Err(ExportPathError::new(
            path,
            ExportPathErrorKind::PackageChanged,
        ));
    }
    Ok(expected)
}

// Public preflight checks contents as well as the path. Delivery performs
// this check on the actual writable handle, which stays open until completion.
fn verify_destination(
    path: &Path,
    format: ReportFormat,
    policy: &ExportPathPolicy,
    reviewed: Option<&ExportReplacements>,
) -> Result<(), ExportPathError> {
    if let Some(expected) = check_destination(path, format, policy, reviewed)?
        && !fs::File::open(path).is_ok_and(|mut file| expected.matches(&mut file))
    {
        return Err(ExportPathError::new(
            path,
            ExportPathErrorKind::PackageChanged,
        ));
    }
    Ok(())
}

// Keep only the prefix a failed write could damage. The rest of the old
// file stays intact until all new bytes have been written successfully.
fn replace_contents(
    file: &mut fs::File,
    stamp: &FileStamp,
    content: &[u8],
    write: impl FnOnce(&mut fs::File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut original = vec![
        0;
        content
            .len()
            .min(usize::try_from(stamp.bytes).unwrap_or(usize::MAX))
    ];
    file.read_exact(&mut original)?;
    file.rewind()?;
    if FileStamp::read(&file.metadata()?)? != *stamp {
        return Err(io::Error::other(
            ExportPathErrorKind::PackageChanged.to_string(),
        ));
    }
    if let Err(error) = write(file, content)
        .and_then(|()| file.sync_data())
        .and_then(|()| file.set_len(content.len() as u64))
    {
        file.rewind()
            .and_then(|()| file.write_all(&original))
            .and_then(|()| file.set_len(stamp.bytes))
            .map_err(|restore| {
                io::Error::other(format!(
                    "{error}. Could not restore the original file. {restore}"
                ))
            })?;
        return Err(error);
    }
    Ok(())
}

fn write_reviewed<const N: usize>(
    policy: &ExportPathPolicy,
    reviewed: Option<&ExportReplacements>,
    approved: Option<&ExportReplacements>,
    documents: [(&Path, ReportFormat, &str); N],
    cancelled: impl Fn() -> bool,
) -> Result<(), String> {
    if reviewed != approved {
        return Err("Review which files will be replaced before saving.".into());
    }
    // Open every replacement without truncation before creating any sibling.
    // On Windows keep other writers and renames out until delivery finishes.
    let mut opened = Vec::with_capacity(N);
    for (path, format, body) in documents {
        if cancelled() {
            return Err("Export cancelled.".into());
        }
        let expected =
            check_destination(path, format, policy, reviewed).map_err(|e| e.to_string())?;
        let existing = if let Some(revision) = expected {
            let mut options = fs::OpenOptions::new();
            options.read(true).write(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.share_mode(1); // FILE_SHARE_READ
            }
            let mut file = options
                .open(path)
                .map_err(|e| format!("Could not open {}. {e}", path.display()))?;
            if !revision.matches(&mut file) {
                return Err(ExportPathErrorKind::PackageChanged.to_string());
            }
            Some((file, &revision.stamp))
        } else {
            None
        };
        opened.push((path, format, existing, body.as_bytes()));
    }
    opened.sort_by_key(|(_, _, file, _)| file.is_some());
    for (path, format, existing, body) in opened {
        if cancelled() {
            return Err("Export cancelled.".into());
        }
        check_destination(path, format, policy, reviewed).map_err(|e| e.to_string())?;
        match existing {
            Some((mut file, stamp)) => replace_contents(&mut file, stamp, body, Write::write_all),
            None => fs::File::create_new(path).and_then(|mut f| f.write_all(body)),
        }
        .map_err(|e| format!("Could not write {}. {e}", path.display()))?;
    }
    Ok(())
}

impl ValidatedSupportPackagePaths {
    #[must_use]
    pub const fn replacements(&self) -> Option<&ExportReplacements> {
        self.replacements.as_ref()
    }

    fn destinations(&self) -> [(&Path, ReportFormat); 3] {
        [
            (&self.json, ReportFormat::Json),
            (&self.text, ReportFormat::Text),
            (&self.html, ReportFormat::Html),
        ]
    }

    /// # Errors
    /// Refuse changes to any of the three sibling destinations.
    pub fn revalidate_with(&self, policy: &ExportPathPolicy) -> Result<Self, ExportPathError> {
        for (path, format) in self.destinations() {
            verify_destination(path, format, policy, self.replacements())?;
        }
        Ok(self.clone())
    }

    /// # Errors
    /// Refuse stale approvals, cancellation and any failed file operation.
    pub fn write_package(
        &self,
        policy: &ExportPathPolicy,
        approved: Option<&ExportReplacements>,
        payload: &crate::SupportPackagePayload,
        cancelled: impl Fn() -> bool,
    ) -> Result<(), String> {
        write_reviewed(
            policy,
            self.replacements(),
            approved,
            [
                (&self.json, ReportFormat::Json, &payload.json),
                (&self.text, ReportFormat::Text, &payload.text),
                (&self.html, ReportFormat::Html, &payload.html),
            ],
            cancelled,
        )
    }
}

/// The directories a user may save a report into, plus the roots that carry
/// the extra application-owned-filename rule: Temp, which every program
/// shares, and the application's own data folders, where a report named like
/// one of its files would replace that file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExportPathPolicy {
    allowed_roots: Vec<PathBuf>,
    temp_root: Option<PathBuf>,
    app_data_roots: Vec<PathBuf>,
}

impl ExportPathPolicy {
    /// Build a policy from already-resolved roots. `temp_root` must also
    /// appear in `allowed_roots` to be reachable at all; it additionally
    /// enables the report-filename restriction inside Temp.
    #[must_use]
    pub fn from_roots(allowed_roots: Vec<PathBuf>, temp_root: Option<PathBuf>) -> Self {
        Self {
            allowed_roots,
            temp_root,
            app_data_roots: Vec::new(),
        }
    }

    /// Build the shipping policy from the current user's resolved folders.
    ///
    /// Unavailable folders are skipped independently, so one missing
    /// redirected folder never disables every other valid destination.
    #[must_use]
    pub fn for_user_folders(
        documents: Option<PathBuf>,
        desktop: Option<PathBuf>,
        downloads: Option<PathBuf>,
        roaming_app_data: Option<PathBuf>,
        temp: Option<PathBuf>,
    ) -> Self {
        let mut allowed_roots = [documents, desktop, downloads]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        // The settings file lives in the second of these.
        let app_data_roots = roaming_app_data.map_or_else(Vec::new, |roaming| {
            vec![
                roaming.join("wfdiag-tauri"),
                roaming.join("com.windowsforum.diagnostics"),
            ]
        });
        allowed_roots.extend(app_data_roots.iter().cloned());
        if let Some(temp) = &temp {
            allowed_roots.push(temp.clone());
        }
        Self {
            allowed_roots,
            temp_root: temp,
            app_data_roots,
        }
    }

    #[must_use]
    pub fn allowed_roots(&self) -> &[PathBuf] {
        &self.allowed_roots
    }

    #[must_use]
    pub fn temp_root(&self) -> Option<&Path> {
        self.temp_root.as_deref()
    }

    /// The application's own data folders among the allowed roots.
    #[must_use]
    pub fn app_data_roots(&self) -> &[PathBuf] {
        &self.app_data_roots
    }
}

/// The process temp directory, using the same `TEMP` then `TMP` order both
/// shells already relied on.
#[must_use]
pub fn process_temp_dir() -> Option<PathBuf> {
    std::env::var_os("TEMP")
        .or_else(|| std::env::var_os("TMP"))
        .map(PathBuf::from)
}

/// Which extensions a destination may carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportExtensionRule {
    /// Exactly the one extension belonging to this report format.
    Format(ReportFormat),
    /// Any of the application's report extensions, used where the caller has
    /// not selected a format (the Tauri `save_results_to_file` boundary).
    AnyReport,
}

/// Does this filename belong to a report this application generates?
///
/// Temp is shared with every other program on the machine, so an export there
/// must additionally look like one of our own files.
// `lower` is already ASCII-lowercased, so these suffix checks are the
// case-insensitive comparison the lint asks for.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
#[must_use]
pub fn filename_is_temp_safe(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    let text_or_html = lower.ends_with(".txt") || lower.ends_with(".html");
    let report_extension = text_or_html || lower.ends_with(".json");
    (lower.starts_with("wfdiag_") && text_or_html)
        || (lower.starts_with(REPORT_PREFIX) && report_extension)
        || (lower.starts_with("support-package-") && report_extension)
}

/// Every allowed save directory — not just Temp — is restricted to the
/// application's own report extensions. Without this, Documents/Desktop/
/// Downloads/app data would accept any filename and extension a caller
/// supplied.
#[must_use]
pub fn has_report_extension(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|lower| {
            REPORT_EXTENSIONS
                .iter()
                .any(|extension| lower.ends_with(extension))
        })
}

/// Accept a bare report filename with no directory component.
///
/// Used where a caller supplies only the name half of a suggested path, so a
/// traversal segment must never survive into the joined result.
///
/// # Errors
/// Returns [`ExportPathError`] when the value carries a path, is empty, or
/// does not use a report extension.
pub fn safe_report_filename(filename: &str) -> Result<&str, ExportPathError> {
    let name = Path::new(filename)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ExportPathError::new(filename, ExportPathErrorKind::FilenameMissing))?;

    if name != filename || name.contains(['/', '\\']) {
        return Err(ExportPathError::new(
            filename,
            ExportPathErrorKind::FilenameContainsPath,
        ));
    }
    if !has_report_extension(Path::new(name)) {
        return Err(ExportPathError::new(
            filename,
            ExportPathErrorKind::NotAReportExtension,
        ));
    }
    Ok(name)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn resolve_dangling_symlink(path: &Path) -> Result<PathBuf, ExportPathError> {
    let mut current = path.to_path_buf();
    for _ in 0..16 {
        let target = std::fs::read_link(&current).map_err(|error| {
            ExportPathError::new(path, ExportPathErrorKind::Canonicalize(error.to_string()))
        })?;
        let parent = current
            .parent()
            .ok_or_else(|| ExportPathError::new(path, ExportPathErrorKind::NoParent))?;
        let canonical_parent = parent.canonicalize().map_err(|error| {
            ExportPathError::new(path, ExportPathErrorKind::Canonicalize(error.to_string()))
        })?;
        let joined = if target.is_absolute() {
            target
        } else {
            canonical_parent.join(target)
        };
        let normalized = normalize_lexically(&joined);
        if let Ok(metadata) = std::fs::symlink_metadata(&normalized)
            && metadata.file_type().is_symlink()
        {
            if let Ok(canonical) = normalized.canonicalize() {
                return Ok(canonical);
            }
            current = normalized;
            continue;
        }
        return Ok(normalized);
    }
    Err(ExportPathError::new(
        path,
        ExportPathErrorKind::Canonicalize("too many levels of symbolic links".to_string()),
    ))
}

/// Resolve the path that will actually be written.
///
/// An existing destination is canonicalized outright. A new one canonicalizes
/// its parent and rejoins the filename, which is what closes the
/// junction/symlink swap window without requiring the file to exist first.
///
/// # Errors
/// Returns [`ExportPathError`] for a relative path, a missing or
/// non-canonicalizable parent, or a path with no filename.
pub fn canonical_candidate(path: &Path) -> Result<PathBuf, ExportPathError> {
    if !path.is_absolute() {
        return Err(ExportPathError::new(path, ExportPathErrorKind::NotAbsolute));
    }
    // `exists()` follows symlinks, so a dangling symlink looks absent and
    // would fall through to the parent-join branch, hiding its target.
    // `symlink_metadata` sees the link itself regardless of its target.
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            if let Ok(canonical) = path.canonicalize() {
                return Ok(canonical);
            }
            return resolve_dangling_symlink(path);
        }
        Ok(_) => {
            return path.canonicalize().map_err(|error| {
                ExportPathError::new(path, ExportPathErrorKind::Canonicalize(error.to_string()))
            });
        }
        Err(_) => {}
    }
    let parent = path
        .parent()
        .ok_or_else(|| ExportPathError::new(path, ExportPathErrorKind::NoParent))?;
    if !parent.is_dir() {
        return Err(ExportPathError::new(
            path,
            ExportPathErrorKind::ParentMissing,
        ));
    }
    let filename = path
        .file_name()
        .ok_or_else(|| ExportPathError::new(path, ExportPathErrorKind::NoFilename))?;
    let canonical_parent = parent.canonicalize().map_err(|error| {
        ExportPathError::new(path, ExportPathErrorKind::Canonicalize(error.to_string()))
    })?;
    Ok(canonical_parent.join(filename))
}

fn canonical_existing_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    // Roots are stable for an `ExportPathPolicy`'s lifetime, and one
    // support-package export validates several paths against the same policy.
    // Cache canonicalization per raw root; failures stay uncached so a
    // transient shell hiccup can retry.
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    roots
        .iter()
        .filter_map(|root| {
            if let Some(cached) = cache.lock().ok().and_then(|cache| cache.get(root).cloned()) {
                return Some(cached);
            }
            let canonical = root.canonicalize().ok()?;
            if let Ok(mut cache) = cache.lock() {
                cache.insert(root.clone(), canonical.clone());
            }
            Some(canonical)
        })
        .collect()
}

/// Validate one destination against the policy, returning the canonical path
/// that was checked.
///
/// # Errors
/// Returns [`ExportPathError`] for a wrong extension, an unresolvable path, a
/// destination outside every allowed root, or a Temp destination that does not
/// use an application-owned report filename.
pub fn validate_report_path_with_policy(
    path: &Path,
    rule: ExportExtensionRule,
    policy: &ExportPathPolicy,
) -> Result<PathBuf, ExportPathError> {
    let check_extension = |target: &Path| match rule {
        ExportExtensionRule::Format(format) => {
            let expected = export_filter_spec(format).extension;
            let matches = target
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case(expected));
            if !matches {
                return Err(ExportPathError::new(
                    target,
                    ExportPathErrorKind::ExtensionMismatch { expected },
                ));
            }
            Ok(())
        }
        ExportExtensionRule::AnyReport => {
            if !has_report_extension(target) {
                return Err(ExportPathError::new(
                    target,
                    ExportPathErrorKind::NotAReportExtension,
                ));
            }
            Ok(())
        }
    };

    check_extension(path)?;

    let candidate = canonical_candidate(path)?;
    // Re-validate the extension on the canonicalized path so a symlink inside
    // an allowed root cannot redirect `report.txt` to a non-report extension.
    check_extension(&candidate)?;

    let allowed_roots = canonical_existing_roots(policy.allowed_roots());
    if !allowed_roots.iter().any(|root| candidate.starts_with(root)) {
        return Err(ExportPathError::new(
            candidate,
            ExportPathErrorKind::OutsideAllowedRoots,
        ));
    }

    if let Some(temp) = policy
        .temp_root
        .as_ref()
        .and_then(|root| root.canonicalize().ok())
        && candidate.starts_with(&temp)
    {
        let safe = candidate
            .file_name()
            .and_then(|filename| filename.to_str())
            .is_some_and(filename_is_temp_safe);
        if !safe {
            return Err(ExportPathError::new(
                candidate,
                ExportPathErrorKind::TempFilenameNotAllowed,
            ));
        }
    }

    if canonical_existing_roots(&policy.app_data_roots)
        .iter()
        .any(|root| candidate.starts_with(root))
        && !candidate
            .file_name()
            .and_then(|filename| filename.to_str())
            .is_some_and(filename_is_temp_safe)
    {
        return Err(ExportPathError::new(
            candidate,
            ExportPathErrorKind::ApplicationDataFilenameNotAllowed,
        ));
    }

    Ok(candidate)
}

/// Format-typed form of [`validate_report_path_with_policy`].
///
/// # Errors
/// Returns [`ExportPathError`] for the same reasons as
/// [`validate_report_path_with_policy`].
pub fn validate_export_path_with_policy(
    path: &Path,
    format: ReportFormat,
    policy: &ExportPathPolicy,
) -> Result<ValidatedExportPath, ExportPathError> {
    let path = validate_report_path_with_policy(path, ExportExtensionRule::Format(format), policy)?;
    let replacements = ExportReplacements::review([path.as_path()])?;
    Ok(ValidatedExportPath {
        path,
        format,
        replacements,
    })
}

/// Derive and validate the three support-package siblings of a selected JSON
/// destination.
///
/// # Errors
/// Returns [`ExportPathError`] when the base is not a JSON destination or when
/// any sibling fails validation.
pub fn validate_support_package_paths_with_policy(
    selected_json: &ValidatedExportPath,
    policy: &ExportPathPolicy,
) -> Result<ValidatedSupportPackagePaths, ExportPathError> {
    if selected_json.format() != ReportFormat::Json {
        return Err(ExportPathError::new(
            selected_json.as_path(),
            ExportPathErrorKind::NotJsonSupportPackageBase,
        ));
    }
    let (json_candidate, text_candidate, html_candidate) =
        shipping_support_package_sibling_paths(selected_json.as_path())?;
    let mut paths = ValidatedSupportPackagePaths {
        json: validate_report_path_with_policy(
            &json_candidate,
            ExportExtensionRule::Format(ReportFormat::Json),
            policy,
        )?,
        text: validate_report_path_with_policy(
            &text_candidate,
            ExportExtensionRule::Format(ReportFormat::Text),
            policy,
        )?,
        html: validate_report_path_with_policy(
            &html_candidate,
            ExportExtensionRule::Format(ReportFormat::Html),
            policy,
        )?,
        replacements: None,
    };
    paths.replacements = ExportReplacements::review(paths.destinations().map(|(path, _)| path))?;
    Ok(paths)
}

/// Match the frontend's case-sensitive `endsWith('.json')` base derivation.
/// In particular, selecting `report.JSON` produces `report.JSON.json`,
/// `report.JSON.txt`, and `report.JSON.html`; `Path::with_extension` would
/// incorrectly collapse that distinct shipping behavior to `report.*`.
///
/// # Errors
/// Returns [`ExportPathError`] when the destination is not valid Unicode.
pub fn shipping_support_package_sibling_paths(
    selected_json: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf), ExportPathError> {
    let selected = selected_json
        .to_str()
        .ok_or_else(|| ExportPathError::new(selected_json, ExportPathErrorKind::NotUnicode))?;
    let base = selected.strip_suffix(".json").unwrap_or(selected);
    Ok((
        PathBuf::from(format!("{base}.json")),
        PathBuf::from(format!("{base}.txt")),
        PathBuf::from(format!("{base}.html")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("wfdiag-export-policy-{name}-{unique}"));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn policy(root: &Path, temp: Option<&Path>) -> ExportPathPolicy {
        ExportPathPolicy::from_roots(
            vec![root.to_path_buf()],
            temp.map(std::path::Path::to_path_buf),
        )
    }

    #[test]
    fn filenames_match_store_2_5_8_for_every_format() {
        let date = ExportUtcDate::new(2026, 8, 30).unwrap();
        assert_eq!(
            suggested_export_filename(ReportFormat::Json, date),
            "wf-diagnostics-2026-08-30.json"
        );
        assert_eq!(
            suggested_export_filename(ReportFormat::Text, date),
            "wf-diagnostics-2026-08-30.txt"
        );
        assert_eq!(
            suggested_export_filename(ReportFormat::Html, date),
            "wf-diagnostics-2026-08-30.html"
        );
    }

    #[test]
    fn dates_reject_invalid_days_and_accept_leap_days() {
        assert!(ExportUtcDate::new(2024, 2, 29).is_ok());
        assert!(ExportUtcDate::new(2100, 2, 29).is_err());
        assert!(ExportUtcDate::new(2026, 4, 31).is_err());
        assert!(ExportUtcDate::new(2026, 13, 1).is_err());
    }

    #[test]
    fn support_package_filename_matches_the_store_iso_timestamp_convention() {
        let timestamp = ExportUtcTimestamp::new(2026, 8, 31, 9, 7, 5, 42).expect("valid timestamp");
        assert_eq!(
            suggested_support_package_filename(timestamp),
            "support-package-2026-08-31T09-07-05-042Z.json"
        );
        assert!(ExportUtcTimestamp::new(2026, 8, 31, 24, 0, 0, 0).is_err());
        assert!(ExportUtcTimestamp::new(2026, 8, 31, 0, 60, 0, 0).is_err());
        assert!(ExportUtcTimestamp::new(2026, 8, 31, 0, 0, 0, 1000).is_err());
    }

    #[test]
    fn filters_are_closed_and_exact() {
        assert_eq!(
            export_filter_spec(ReportFormat::Json),
            ExportFilterSpec {
                display_name: "JSON",
                pattern: "*.json",
                extension: "json"
            }
        );
        assert_eq!(export_filter_spec(ReportFormat::Text).pattern, "*.txt");
        assert_eq!(export_filter_spec(ReportFormat::Html).pattern, "*.html");
    }

    #[test]
    fn path_policy_accepts_allowed_root_and_exact_extension() {
        let root = scratch("allowed");
        let policy = policy(&root, None);
        let path = root.join("wf-diagnostics-2026-08-30.txt");
        let validated =
            validate_export_path_with_policy(&path, ReportFormat::Text, &policy).unwrap();
        assert_eq!(validated.format(), ReportFormat::Text);
        // The destination does not exist yet, so validation canonicalizes
        // the parent and rejoins the filename. On current Windows Rust that
        // canonical parent may use the equivalent `\\?\` extended prefix.
        assert_eq!(
            validated.as_path(),
            root.canonicalize()
                .unwrap()
                .join("wf-diagnostics-2026-08-30.txt")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_policy_rejects_escape_and_mismatched_extension() {
        let root = scratch("root");
        let outside = scratch("outside");
        let policy = policy(&root, None);
        assert!(
            validate_export_path_with_policy(
                &outside.join("wf-diagnostics-2026-08-30.txt"),
                ReportFormat::Text,
                &policy
            )
            .is_err()
        );
        assert!(
            validate_export_path_with_policy(
                &root.join("wf-diagnostics-2026-08-30.json"),
                ReportFormat::Text,
                &policy
            )
            .is_err()
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn temp_requires_an_application_owned_report_name() {
        let root = scratch("temp");
        let policy = policy(&root, Some(&root));
        assert!(
            validate_export_path_with_policy(&root.join("random.txt"), ReportFormat::Text, &policy)
                .is_err()
        );
        assert!(
            validate_export_path_with_policy(
                &root.join("wf-diagnostics-2026-08-30.txt"),
                ReportFormat::Text,
                &policy
            )
            .is_ok()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn any_report_rule_accepts_every_report_extension_but_nothing_else() {
        let root = scratch("any-report");
        let policy = policy(&root, None);
        for filename in ["report.txt", "report.html", "report.JSON"] {
            assert!(
                validate_report_path_with_policy(
                    &root.join(filename),
                    ExportExtensionRule::AnyReport,
                    &policy
                )
                .is_ok(),
                "{filename}"
            );
        }
        let error = validate_report_path_with_policy(
            &root.join("run.bat"),
            ExportExtensionRule::AnyReport,
            &policy,
        )
        .unwrap_err();
        assert_eq!(error.kind(), &ExportPathErrorKind::NotAReportExtension);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_parent_directory_is_reported_distinctly() {
        let root = scratch("missing-parent");
        let policy = policy(&root, None);
        let error = validate_report_path_with_policy(
            &root.join("nope").join("report.txt"),
            ExportExtensionRule::AnyReport,
            &policy,
        )
        .unwrap_err();
        assert_eq!(error.kind(), &ExportPathErrorKind::ParentMissing);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn temp_filename_rules_allow_app_reports_only() {
        for filename in [
            "wfdiag_report.txt",
            "wfdiag_report.html",
            "wf-diagnostics-2026-06-22.txt",
            "wf-diagnostics-2026-06-22.html",
            "wf-diagnostics-2026-06-22.json",
            "support-package-2026-06-22T12-00-00.json",
            "support-package-2026-06-22T12-00-00.txt",
            "support-package-2026-06-22T12-00-00.html",
        ] {
            assert!(filename_is_temp_safe(filename), "{filename}");
        }

        for filename in [
            "wfdiag_report.json",
            "support-package-2026-06-22.exe",
            "other-report.txt",
            "wf-diagnostics-2026-06-22.exe",
        ] {
            assert!(!filename_is_temp_safe(filename), "{filename}");
        }
    }

    #[test]
    fn has_report_extension_applies_outside_temp_too() {
        assert!(has_report_extension(Path::new(
            r"C:\Users\me\Documents\wf-diagnostics.txt"
        )));
        assert!(has_report_extension(Path::new(
            r"C:\Users\me\Desktop\report.html"
        )));
        assert!(has_report_extension(Path::new(
            r"C:\Users\me\Downloads\report.JSON"
        )));
        assert!(!has_report_extension(Path::new(
            r"C:\Users\me\Desktop\run.bat"
        )));
        assert!(!has_report_extension(Path::new(
            r"C:\Users\me\Documents\startup.vbs"
        )));
        assert!(!has_report_extension(Path::new(
            r"C:\Users\me\Documents\noext"
        )));
    }

    #[test]
    fn safe_report_filename_rejects_paths_and_non_report_extensions() {
        assert_eq!(
            safe_report_filename("wf-diagnostics-2026-06-22.txt").unwrap(),
            "wf-diagnostics-2026-06-22.txt"
        );
        assert!(safe_report_filename("../report.txt").is_err());
        assert!(safe_report_filename("nested/report.txt").is_err());
        assert!(safe_report_filename("report.exe").is_err());
    }

    #[test]
    fn file_delivery_is_bound_to_the_exact_review_in_every_format() {
        let root = scratch("single-review");
        let policy = policy(&root, None);
        for format in [ReportFormat::Text, ReportFormat::Html, ReportFormat::Json] {
            let path = root.join(format!("report.{}", export_filter_spec(format).extension));
            let select = || validate_export_path_with_policy(&path, format, &policy).unwrap();
            let fresh = select();
            assert!(fresh.replacements().is_none());
            assert!(
                fresh
                    .write_report(&policy, None, "content", || true)
                    .is_err()
            );
            assert!(!path.exists());
            fs::write(&path, "late").unwrap();
            assert!(
                fresh
                    .write_report(&policy, None, "content", || false)
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "late");

            let existing = select();
            let approved = existing.replacements();
            assert!(
                existing
                    .write_report(&policy, None, "no", || false)
                    .is_err()
            );
            assert!(
                select()
                    .write_report(&policy, approved, "no", || false)
                    .is_err()
            );
            let previous = fs::metadata(&path).unwrap().modified().unwrap();
            fs::write(&path, "edit").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(previous)
                .unwrap();
            assert!(existing.revalidate_with(&policy).is_err());
            assert!(
                existing
                    .write_report(&policy, approved, "no", || false)
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "edit");
            let next = select();
            next.write_report(&policy, next.replacements(), "ok", || false)
                .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "ok");
            let removed = select();
            fs::remove_file(&path).unwrap();
            assert!(
                removed
                    .write_report(&policy, removed.replacements(), "no", || false)
                    .is_err()
            );
            assert!(!path.exists());
            select()
                .write_report(&policy, None, "new", || false)
                .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_partial_replacement_write_restores_the_old_contents_and_length() {
        let root = scratch("restore-file");
        let path = root.join("report.txt");
        for original in ["short", "a longer original file with a tail"] {
            fs::write(&path, original).unwrap();
            let stamp = file_stamp(&path).unwrap().unwrap();
            let mut file = fs::File::options()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            let result = replace_contents(&mut file, &stamp, b"new report", |file, bytes| {
                file.write_all(&bytes[..8])?;
                Err(io::Error::other("write interrupted"))
            });
            assert!(result.is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn support_package_validates_every_sibling_destination() {
        let root = scratch("support-package");
        let policy = policy(&root, Some(&root));
        let selected = validate_export_path_with_policy(
            &root.join("support-package-2026-08-31T09-07-05-042Z.json"),
            ReportFormat::Json,
            &policy,
        )
        .unwrap();

        let paths = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        assert!(
            paths
                .json
                .ends_with("support-package-2026-08-31T09-07-05-042Z.json")
        );
        assert!(
            paths
                .text
                .ends_with("support-package-2026-08-31T09-07-05-042Z.txt")
        );
        assert!(
            paths
                .html
                .ends_with("support-package-2026-08-31T09-07-05-042Z.html")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn support_package_siblings_match_the_frontend_case_sensitive_json_suffix() {
        let lowercase = PathBuf::from(r"C:\Reports\case.json");
        let (json, text, html) = shipping_support_package_sibling_paths(&lowercase).unwrap();
        assert_eq!(json, PathBuf::from(r"C:\Reports\case.json"));
        assert_eq!(text, PathBuf::from(r"C:\Reports\case.txt"));
        assert_eq!(html, PathBuf::from(r"C:\Reports\case.html"));

        let uppercase = PathBuf::from(r"C:\Reports\case.JSON");
        let (json, text, html) = shipping_support_package_sibling_paths(&uppercase).unwrap();
        assert_eq!(json, PathBuf::from(r"C:\Reports\case.JSON.json"));
        assert_eq!(text, PathBuf::from(r"C:\Reports\case.JSON.txt"));
        assert_eq!(html, PathBuf::from(r"C:\Reports\case.JSON.html"));
    }

    #[test]
    fn package_requires_the_specific_replacement_list_and_checks_again_at_write() {
        let root = scratch("replace-package");
        let policy = policy(&root, None);
        let selected = validate_export_path_with_policy(
            &root.join("session.json"),
            ReportFormat::Json,
            &policy,
        )
        .unwrap();
        let txt = root.join("session.txt");
        fs::write(&txt, "unrelated notes").unwrap();
        let paths = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        let approval = paths.replacements().unwrap();
        assert_eq!(approval.paths().collect::<Vec<_>>(), [&*paths.text]);
        let second_review = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        assert_ne!(second_review.replacements(), Some(approval));
        let package = crate::SupportPackagePayload {
            json: "{}".into(),
            text: "notes".into(),
            html: "web".into(),
        };
        assert!(
            paths
                .write_package(&policy, None, &package, || false)
                .is_err()
        );
        assert_eq!(fs::read_to_string(&txt).unwrap(), "unrelated notes");
        assert!(!paths.json.exists());
        fs::write(&paths.html, "late arrival").unwrap();
        assert!(
            paths
                .write_package(&policy, Some(approval), &package, || false)
                .is_err()
        );
        assert!(!paths.json.exists());
        assert_eq!(fs::read_to_string(&paths.html).unwrap(), "late arrival");
        let updated = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        assert!(
            updated
                .write_package(&policy, Some(approval), &package, || false)
                .is_err()
        );
        updated
            .write_package(&policy, updated.replacements(), &package, || false)
            .unwrap();
        assert_eq!(fs::read_to_string(&txt).unwrap(), package.text);
        assert_eq!(fs::read_to_string(&updated.json).unwrap(), package.json);
        assert_eq!(fs::read_to_string(&updated.html).unwrap(), package.html);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_and_a_collision_during_delivery_leave_reviewed_files_untouched() {
        let root = scratch("package-cancel");
        let policy = policy(&root, None);
        let json = root.join("existing.json");
        fs::write(&json, "existing JSON").unwrap();
        let selected =
            validate_export_path_with_policy(&json, ReportFormat::Json, &policy).unwrap();
        let paths = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        let package = crate::SupportPackagePayload {
            json: "{}".into(),
            text: "notes".into(),
            html: "web".into(),
        };
        let approved = paths.replacements();
        assert!(
            paths
                .write_package(&policy, approved, &package, || true)
                .is_err()
        );
        assert!(!paths.text.exists() && !paths.html.exists());
        let collision = || {
            fs::write(&paths.text, "new unrelated file").unwrap();
            false
        };
        assert!(
            paths
                .write_package(&policy, approved, &package, collision)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(&paths.text).unwrap(),
            "new unrelated file"
        );
        assert_eq!(fs::read_to_string(&json).unwrap(), "existing JSON");
        assert!(!paths.html.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_sibling_during_preview_requires_another_review() {
        let root = scratch("late-sibling");
        let policy = policy(&root, None);
        let selected = validate_export_path_with_policy(
            &root.join("session.json"),
            ReportFormat::Json,
            &policy,
        )
        .unwrap();
        let paths = validate_support_package_paths_with_policy(&selected, &policy).unwrap();
        fs::write(&paths.html, "existing page").unwrap();
        assert!(paths.revalidate_with(&policy).is_err());
        assert_eq!(fs::read_to_string(&paths.html).unwrap(), "existing page");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn support_package_write_time_revalidation_rejects_a_changed_sibling() {
        let allowed = scratch("support-revalidate-allowed");
        let outside = scratch("support-revalidate-outside");
        let policy = policy(&allowed, None);
        let paths = ValidatedSupportPackagePaths {
            json: allowed.join("support-package-case.json"),
            text: outside.join("support-package-case.txt"),
            html: allowed.join("support-package-case.html"),
            replacements: None,
        };

        assert!(paths.revalidate_with(&policy).is_err());

        fs::remove_dir_all(allowed).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_to_outside_is_rejected_and_inside_is_accepted() {
        use std::os::unix::fs::symlink;
        let root = scratch("dangling-root");
        let outside = scratch("dangling-outside");
        let policy = policy(&root, None);
        // Dangling: target does not exist, so exists() is false.
        symlink(
            outside.join("target.txt"),
            root.join("wf-diagnostics-2026-08-30.txt"),
        )
        .unwrap();
        assert!(
            validate_export_path_with_policy(
                &root.join("wf-diagnostics-2026-08-30.txt"),
                ReportFormat::Text,
                &policy
            )
            .is_err(),
            "dangling symlink to outside must be rejected"
        );
        // Dangling symlink whose resolved target is inside the allowed root.
        symlink(
            root.join("real-target.txt"),
            root.join("wf-diagnostics-inside.txt"),
        )
        .unwrap();
        let validated = validate_export_path_with_policy(
            &root.join("wf-diagnostics-inside.txt"),
            ReportFormat::Text,
            &policy,
        )
        .expect("dangling symlink to inside target must be accepted");
        assert_eq!(
            validated.as_path(),
            root.canonicalize().unwrap().join("real-target.txt")
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn dangling_symlink_to_outside_is_rejected() {
        use std::os::windows::fs::symlink_file;
        let root = scratch("dangling-root");
        let outside = scratch("dangling-outside");
        let policy = policy(&root, None);
        if symlink_file(
            outside.join("target.txt"),
            root.join("wf-diagnostics-2026-08-30.txt"),
        )
        .is_ok()
        {
            assert!(
                validate_export_path_with_policy(
                    &root.join("wf-diagnostics-2026-08-30.txt"),
                    ReportFormat::Text,
                    &policy
                )
                .is_err()
            );
        }
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn user_folder_policy_adds_both_app_data_roots_and_temp() {
        let policy = ExportPathPolicy::for_user_folders(
            Some(PathBuf::from("/docs")),
            None,
            Some(PathBuf::from("/downloads")),
            Some(PathBuf::from("/roaming")),
            Some(PathBuf::from("/temp")),
        );
        assert_eq!(
            policy.allowed_roots(),
            [
                PathBuf::from("/docs"),
                PathBuf::from("/downloads"),
                PathBuf::from("/roaming/wfdiag-tauri"),
                PathBuf::from("/roaming/com.windowsforum.diagnostics"),
                PathBuf::from("/temp"),
            ]
        );
        assert_eq!(policy.temp_root(), Some(Path::new("/temp")));
        assert_eq!(
            policy.app_data_roots(),
            [
                PathBuf::from("/roaming/wfdiag-tauri"),
                PathBuf::from("/roaming/com.windowsforum.diagnostics"),
            ]
        );
    }

    #[test]
    fn an_export_cannot_replace_a_file_in_the_applications_own_folder() {
        let roaming = scratch("roaming");
        let documents = scratch("documents");
        let own = roaming.join("com.windowsforum.diagnostics");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("settings.json"), b"{}").unwrap();
        let policy = ExportPathPolicy::for_user_folders(
            Some(documents.clone()),
            None,
            None,
            Some(roaming.clone()),
            None,
        );
        for name in [
            "settings.json",
            "Settings.JSON",
            "notes.json",
            "update.json",
        ] {
            let refused =
                validate_export_path_with_policy(&own.join(name), ReportFormat::Json, &policy)
                    .unwrap_err();
            assert_eq!(
                refused.kind(),
                &ExportPathErrorKind::ApplicationDataFilenameNotAllowed,
                "{name}"
            );
        }
        // The app's own report names are still welcome there, and a user's
        // own folder takes any report name.
        let suggested =
            suggested_export_filename(ReportFormat::Json, ExportUtcDate::new(2026, 6, 12).unwrap());
        assert!(
            validate_export_path_with_policy(&own.join(&suggested), ReportFormat::Json, &policy)
                .is_ok(),
            "{suggested}"
        );
        assert!(
            validate_export_path_with_policy(
                &documents.join("settings.json"),
                ReportFormat::Json,
                &policy
            )
            .is_ok()
        );
        fs::remove_dir_all(roaming).unwrap();
        fs::remove_dir_all(documents).unwrap();
    }
}
