#![allow(dead_code)]

use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use cap_fs_ext::DirExt;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, DirBuilder};
use tempfile::TempDir;

use crate::error::{Result, SkillsError};

const TEMP_FILE_ATTEMPTS: usize = 64;

/// Rejects `path` if it exists and is a symbolic link.
/// Missing paths are allowed and return `Ok(())`.
pub(crate) fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(SkillsError::UnsafeSymlink {
            path: path.to_path_buf(),
        }),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SkillsError::io(
            format!("inspecting {}", path.display()),
            err,
        )),
    }
}

/// Clears privileged and special Unix permission bits (setuid, setgid, sticky)
/// while preserving standard rwx owner/group/other bits.
pub(crate) fn sanitize_mode(mode: u32) -> u32 {
    mode & 0o777
}

/// Canonicalizes `root` once and verifies it is an existing directory.
pub(crate) fn resolve_trusted_root(root: &Path) -> Result<PathBuf> {
    let canonical = fs::canonicalize(root)
        .map_err(|err| SkillsError::io(format!("canonicalizing {}", root.display()), err))?;
    if !canonical.is_dir() {
        return Err(SkillsError::NotADirectory { path: canonical });
    }
    Ok(canonical)
}

/// Walks every relative component of `rel` beneath an already-verified real
/// directory `root`, rejecting symlinks, non-directories, and traversal
/// components (`..`, root, or Windows prefixes).
///
/// Returns `Ok(None)` if any component does not exist yet, or `Ok(Some(path))`
/// if the entire chain exists as real directories.
pub(crate) fn verify_existing_real_dir_chain(root: &Path, rel: &Path) -> Result<Option<PathBuf>> {
    verify_existing_real_dir(root)?;

    let mut cur = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                cur.push(part);
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(SkillsError::UnsafeSymlink { path: cur });
                        }
                        if !meta.file_type().is_dir() {
                            return Err(SkillsError::NotADirectory { path: cur });
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => {
                        return Err(SkillsError::io(
                            format!("inspecting directory {}", cur.display()),
                            err,
                        ));
                    }
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SkillsError::PathOutsideRoot {
                    path: rel.to_path_buf(),
                    root: root.to_path_buf(),
                });
            }
        }
    }
    Ok(Some(cur))
}

/// Ensures `root` is an existing real directory (not a symlink) and walks every
/// relative component in `rel`, rejecting symlinks, non-directories, and traversal
/// components (`..`, root, or Windows prefixes). Missing directories are created
/// with owner-only permissions (`0o700` on Unix).
pub(crate) fn ensure_real_dir_chain(root: &Path, rel: &Path) -> Result<PathBuf> {
    verify_existing_real_dir(root)?;

    let mut cur = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                cur.push(part);
                ensure_single_real_dir(&cur)?;
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SkillsError::PathOutsideRoot {
                    path: rel.to_path_buf(),
                    root: root.to_path_buf(),
                });
            }
        }
    }
    Ok(cur)
}

pub(crate) fn verify_existing_real_dir(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)
        .map_err(|err| SkillsError::io(format!("inspecting directory {}", dir.display()), err))?;
    if meta.file_type().is_symlink() {
        return Err(SkillsError::UnsafeSymlink {
            path: dir.to_path_buf(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(SkillsError::NotADirectory {
            path: dir.to_path_buf(),
        });
    }
    Ok(())
}

fn ensure_single_real_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SkillsError::UnsafeSymlink {
                    path: dir.to_path_buf(),
                });
            }
            if !meta.file_type().is_dir() {
                return Err(SkillsError::NotADirectory {
                    path: dir.to_path_buf(),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => match create_private_dir(dir) {
            Ok(()) => Ok(()),
            Err(create_err) if create_err.kind() == io::ErrorKind::AlreadyExists => {
                verify_existing_real_dir(dir)
            }
            Err(create_err) => Err(SkillsError::io(
                format!("creating directory {}", dir.display()),
                create_err,
            )),
        },
        Err(err) => Err(SkillsError::io(
            format!("inspecting directory {}", dir.display()),
            err,
        )),
    }
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(dir)
    }
}

/// Creates a private (`0o700` on Unix) temporary directory inside `parent`.
/// Rejects `parent` if it is a symlink or not an existing real directory.
pub(crate) fn private_tempdir_in(parent: &Path) -> Result<TempDir> {
    private_tempdir_in_with_prefix(parent, ".skills-tmp-")
}

/// Creates a private (`0o700` on Unix) temporary directory with `prefix` inside
/// `parent`. Rejects `parent` if it is a symlink or not an existing real directory.
pub(crate) fn private_tempdir_in_with_prefix(parent: &Path, prefix: &str) -> Result<TempDir> {
    verify_existing_real_dir(parent)?;

    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(parent).map_err(|err| {
        SkillsError::io(
            format!("creating private temp directory in {}", parent.display()),
            err,
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Explicitly chmod to 0o700 so a setgid parent directory on Linux
        // cannot propagate S_ISGID into the private staging directory.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).map_err(|err| {
            SkillsError::io(
                format!("restricting temp directory {}", dir.path().display()),
                err,
            )
        })?;
    }
    Ok(dir)
}

/// Clears any inherited setuid/setgid/sticky bits on an existing directory
/// (e.g. when a parent directory on Linux has `S_ISGID` set).
pub(crate) fn clear_dir_special_bits(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = fs::symlink_metadata(dir)
            .map_err(|err| SkillsError::io(format!("inspecting {}", dir.display()), err))?;
        if meta.file_type().is_symlink() {
            return Err(SkillsError::UnsafeSymlink {
                path: dir.to_path_buf(),
            });
        }
        let raw_mode = meta.mode();
        if raw_mode & 0o7000 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(sanitize_mode(raw_mode))).map_err(
                |err| SkillsError::io(format!("sanitizing permissions on {}", dir.display()), err),
            )?;
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Creates a private (`0o700` on Unix) temporary directory in the system temp dir.
pub(crate) fn private_system_tempdir(prefix: &str) -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder
        .tempdir()
        .map_err(|err| SkillsError::io("creating private system temp directory", err))
}

/// Removes a directory tree without following symlinks.
///
/// Refuses if `dir` itself is a symlink (`UnsafeSymlink`) or not a directory
/// (`NotADirectory`). Delegates recursive removal to `std::fs::remove_dir_all`,
/// which uses descriptor-relative `O_NOFOLLOW` operations on Unix and
/// reparse-point-safe handles on Windows to prevent TOCTOU symlink races.
/// Missing `dir` is a no-op.
pub(crate) fn remove_dir_tree_no_follow(dir: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(SkillsError::io(
                format!("inspecting {}", dir.display()),
                err,
            ));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(SkillsError::UnsafeSymlink {
            path: dir.to_path_buf(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(SkillsError::NotADirectory {
            path: dir.to_path_buf(),
        });
    }

    match fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(SkillsError::io(
            format!("removing directory {}", dir.display()),
            err,
        )),
    }
}

/// An open project directory. Paths are kept separately for diagnostics only.
pub(crate) struct StoreDir {
    pub dir: Dir,
    pub path: PathBuf,
}

impl StoreDir {
    pub(crate) fn open(cwd: &Path, rel: &Path, create: bool) -> Result<Option<Self>> {
        let cwd = resolve_trusted_root(cwd)?;
        let anchor = cwd.ancestors().last().unwrap_or(&cwd);
        let from_anchor = cwd
            .strip_prefix(anchor)
            .map_err(|_| SkillsError::PathOutsideRoot {
                path: cwd.clone(),
                root: anchor.to_path_buf(),
            })?;
        let mut current = Self {
            dir: Dir::open_ambient_dir(anchor, ambient_authority())
                .map_err(|e| SkillsError::io(format!("opening {}", anchor.display()), e))?,
            path: anchor.to_path_buf(),
        };
        for (path, create) in [(from_anchor, false), (rel, create)] {
            for component in path.components() {
                match component {
                    Component::CurDir => {}
                    Component::Normal(name) => {
                        let Some(next) = current.child(name, create)? else {
                            return Ok(None);
                        };
                        current = next;
                    }
                    _ => {
                        return Err(SkillsError::PathOutsideRoot {
                            path: rel.to_path_buf(),
                            root: cwd.clone(),
                        });
                    }
                }
            }
        }
        Ok(Some(current))
    }

    // Each lookup uses a single component, so no-follow also covers the entire lookup.
    fn child(&self, name: &std::ffi::OsStr, create: bool) -> Result<Option<Self>> {
        let path = self.path.join(name);
        let mut opened = self.dir.open_dir_nofollow(name);
        if create
            && opened
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            match self.dir.create_dir_with(name, &private_dir_builder()) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(SkillsError::io(format!("creating {}", path.display()), e)),
            }
            opened = self.dir.open_dir_nofollow(name);
        }
        match opened {
            Ok(dir) => Ok(Some(Self { dir, path })),
            Err(e) => {
                // Classify failures for users; this metadata never authorizes an open.
                match self.dir.symlink_metadata(name) {
                    Ok(meta) if meta.is_symlink() => Err(SkillsError::UnsafeSymlink { path }),
                    Ok(meta) if !meta.is_dir() => Err(SkillsError::NotADirectory { path }),
                    _ if !create && e.kind() == io::ErrorKind::NotFound => Ok(None),
                    _ => Err(SkillsError::io(format!("opening {}", path.display()), e)),
                }
            }
        }
    }

    pub(crate) fn remove_subdir(&self, name: &std::ffi::OsStr) -> Result<()> {
        let path = self.path.join(name);
        match self.dir.symlink_metadata(name) {
            Ok(meta) if meta.is_symlink() => return Err(SkillsError::UnsafeSymlink { path }),
            Ok(meta) if !meta.is_dir() => return Err(SkillsError::NotADirectory { path }),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SkillsError::io(format!("inspecting {}", path.display()), e)),
        }
        match remove_dir_at(&self.dir, name) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SkillsError::io(format!("removing {}", path.display()), e)),
        }
    }
}

pub(crate) fn private_dir_builder() -> DirBuilder {
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use cap_std::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder
}

pub(crate) fn remove_dir_at(parent: &Dir, name: &std::ffi::OsStr) -> io::Result<()> {
    #[cfg(unix)]
    return parent.remove_dir_all(name);
    #[cfg(not(unix))]
    {
        // Keep the parent open even when closing an emptied child for removal.
        let child = parent.open_dir_nofollow(name)?;
        for entry in child.entries()? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.file_type()?.is_dir() {
                remove_dir_at(&child, &name)?;
            } else {
                child.remove_file_or_symlink(name)?;
            }
        }
        drop(child);
        parent.remove_dir(name)
    }
}

pub(crate) fn remove_store_subdir_contained(
    cwd: &Path,
    store_dir: &str,
    rel_under_store: &Path,
) -> Result<()> {
    let full_rel = Path::new(store_dir).join(rel_under_store);
    let name = full_rel
        .file_name()
        .ok_or_else(|| SkillsError::InvalidDestinationPath {
            path: full_rel.clone(),
        })?;
    let parent = full_rel
        .parent()
        .ok_or_else(|| SkillsError::InvalidDestinationPath {
            path: full_rel.clone(),
        })?;
    if let Some(dir) = StoreDir::open(cwd, parent, false)? {
        dir.remove_subdir(name)?;
    }
    Ok(())
}

/// Copies a single regular file from `src` to `dest` using open-then-inspect:
/// opens `src` with `O_NOFOLLOW` on Unix, verifies via the opened handle's
/// metadata (`fstat`) that it is a regular file, creates `dest` exclusively
/// (`create_new` + `O_NOFOLLOW` + `0o600` on Unix), copies from the opened
/// handle, and applies `sanitize_mode` from the `fstat`'d mode.
pub(crate) fn copy_file_no_follow_sanitized(src: &Path, dest: &Path) -> Result<()> {
    reject_symlink(dest)?;

    let mut src_opts = OpenOptions::new();
    src_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        src_opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(src)
            .map_err(|err| SkillsError::io(format!("inspecting {}", src.display()), err))?;
        if meta.file_type().is_symlink() {
            return Err(SkillsError::SymlinkRejected {
                path: src.to_path_buf(),
            });
        }
    }

    let mut src_file = src_opts.open(src).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return SkillsError::SymlinkRejected {
                path: src.to_path_buf(),
            };
        }
        SkillsError::io(format!("opening {}", src.display()), err)
    })?;

    let src_meta = src_file
        .metadata()
        .map_err(|err| SkillsError::io(format!("fstat {}", src.display()), err))?;
    if !src_meta.file_type().is_file() {
        return Err(SkillsError::io(
            format!("copying {}", src.display()),
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "source entry is not a regular file",
            ),
        ));
    }

    let mut dst_opts = OpenOptions::new();
    dst_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        dst_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }

    let mut dst_file = dst_opts
        .open(dest)
        .map_err(|err| SkillsError::io(format!("creating {}", dest.display()), err))?;

    let copy_res = (|| -> io::Result<()> {
        io::copy(&mut src_file, &mut dst_file)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = sanitize_mode(src_meta.mode());
            dst_file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    })();

    drop(dst_file);

    if let Err(err) = copy_res {
        let _ = fs::remove_file(dest);
        return Err(SkillsError::io(
            format!("copying {} to {}", src.display(), dest.display()),
            err,
        ));
    }

    Ok(())
}

/// Recursively verifies that `dir` contains no symlinks and (on Unix) no
/// setuid/setgid/sticky mode bits (`0o7000`). Used as a pre-publish safety
/// assertion before moving a staged skill into the store.
pub(crate) fn assert_no_symlinks_or_special_bits(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)
        .map_err(|err| SkillsError::io(format!("inspecting {}", dir.display()), err))?;
    if meta.file_type().is_symlink() {
        return Err(SkillsError::SymlinkRejected {
            path: dir.to_path_buf(),
        });
    }
    check_no_special_bits(dir, &meta)?;
    if !meta.file_type().is_dir() {
        return Ok(());
    }

    for entry in fs::read_dir(dir)
        .map_err(|err| SkillsError::io(format!("reading {}", dir.display()), err))?
    {
        let entry = entry
            .map_err(|err| SkillsError::io(format!("reading entry in {}", dir.display()), err))?;
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)
            .map_err(|err| SkillsError::io(format!("inspecting {}", path.display()), err))?;
        if entry_meta.file_type().is_symlink() {
            return Err(SkillsError::SymlinkRejected { path });
        }
        check_no_special_bits(&path, &entry_meta)?;
        if entry_meta.file_type().is_dir() {
            assert_no_symlinks_or_special_bits(&path)?;
        }
    }

    Ok(())
}

#[cfg(unix)]
fn check_no_special_bits(path: &Path, meta: &fs::Metadata) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let special = meta.mode() & 0o7000;
    if special != 0 {
        return Err(SkillsError::PrivilegedModeRejected {
            path: path.to_path_buf(),
            mode: meta.mode() & 0o7777,
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_no_special_bits(_path: &Path, _meta: &fs::Metadata) -> Result<()> {
    Ok(())
}

/// Atomically writes `bytes` to `dest` via an exclusively created temporary file
/// in the same verified parent directory. Refuses to follow symlinks at `dest`
/// or its parent directory.
pub(crate) fn write_file_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        Some(_) => Path::new("."),
        None => {
            return Err(SkillsError::InvalidDestinationPath {
                path: dest.to_path_buf(),
            });
        }
    };
    verify_existing_real_dir(parent)?;

    let existing_mode = inspect_write_destination(dest)?;
    let (mut file, tmp_path) = create_exclusive_temp_file(parent)?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.flush()?;
        apply_sanitized_mode(&file, existing_mode)?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillsError::io(
            format!("writing temporary file for {}", dest.display()),
            err,
        ));
    }

    if let Err(err) = reject_symlink(dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SkillsError::io(
            format!("renaming temporary file to {}", dest.display()),
            err,
        ));
    }

    Ok(())
}

fn inspect_write_destination(dest: &Path) -> Result<Option<u32>> {
    match fs::symlink_metadata(dest) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SkillsError::UnsafeSymlink {
                    path: dest.to_path_buf(),
                });
            }
            if meta.file_type().is_dir() {
                return Err(SkillsError::io(
                    format!("writing {}", dest.display()),
                    io::Error::new(io::ErrorKind::IsADirectory, "destination is a directory"),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                Ok(Some(sanitize_mode(meta.mode())))
            }
            #[cfg(not(unix))]
            {
                Ok(None)
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(SkillsError::io(
            format!("inspecting {}", dest.display()),
            err,
        )),
    }
}

fn create_exclusive_temp_file(parent: &Path) -> Result<(fs::File, PathBuf)> {
    let pid = std::process::id();
    for attempt in 0..TEMP_FILE_ATTEMPTS {
        let nonce = random_u64(attempt as u64);
        let candidate = parent.join(format!(".skills-tmp-{pid}-{nonce:016x}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        match opts.open(&candidate) {
            Ok(file) => return Ok((file, candidate)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(SkillsError::io(
                    format!("creating temporary file in {}", parent.display()),
                    err,
                ));
            }
        }
    }
    Err(SkillsError::io(
        format!("creating temporary file in {}", parent.display()),
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted temporary filename attempts",
        ),
    ))
}

pub(crate) fn random_u64(salt: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(salt);
    hasher.finish()
}

#[cfg(unix)]
fn apply_sanitized_mode(file: &fs::File, existing_mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = existing_mode {
        file.set_permissions(fs::Permissions::from_mode(sanitize_mode(mode)))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_sanitized_mode(_file: &fs::File, _existing_mode: Option<u32>) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn sanitize_mode_clears_special_bits_and_preserves_rwx() {
        assert_eq!(sanitize_mode(0o4755), 0o755);
        assert_eq!(sanitize_mode(0o2755), 0o755);
        assert_eq!(sanitize_mode(0o1777), 0o777);
        assert_eq!(sanitize_mode(0o106644), 0o644);
        assert_eq!(sanitize_mode(0o0600), 0o600);
    }

    #[test]
    fn ensure_real_dir_chain_creates_nested_dirs_and_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();

        let created = ensure_real_dir_chain(&root, Path::new("a/b/c")).unwrap();
        assert_eq!(created, root.join("a/b/c"));
        assert!(created.is_dir());

        assert!(matches!(
            ensure_real_dir_chain(&root, Path::new("a/../escape")),
            Err(SkillsError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            ensure_real_dir_chain(&root, Path::new("/etc")),
            Err(SkillsError::PathOutsideRoot { .. })
        ));

        let file_path = root.join("not-a-dir");
        fs::write(&file_path, b"hi").unwrap();
        assert!(matches!(
            ensure_real_dir_chain(&root, Path::new("not-a-dir/sub")),
            Err(SkillsError::NotADirectory { .. })
        ));
    }

    #[test]
    fn write_file_atomic_creates_and_replaces_regular_files() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let dest = root.join("config.toml");

        write_file_atomic(&dest, b"first").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"first");

        write_file_atomic(&dest, b"second").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"second");

        // No temporary files left behind.
        let entries: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn reject_symlink_and_dir_chain_block_symlinks() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let outside = TempDir::new().unwrap();
        let outside_dir = fs::canonicalize(outside.path()).unwrap();

        let dir_link = root.join("linked");
        symlink(&outside_dir, &dir_link).unwrap();

        assert!(matches!(
            reject_symlink(&dir_link),
            Err(SkillsError::UnsafeSymlink { .. })
        ));
        assert!(reject_symlink(&root.join("missing")).is_ok());

        assert!(matches!(
            ensure_real_dir_chain(&root, Path::new("linked/sub")),
            Err(SkillsError::UnsafeSymlink { .. })
        ));
        assert!(!outside_dir.join("sub").exists());

        // Created dirs should be owner-only (0o700).
        let created = ensure_real_dir_chain(&root, Path::new("fresh/child")).unwrap();
        assert_eq!(
            fs::symlink_metadata(&created).unwrap().mode() & 0o777,
            0o700
        );

        // private_tempdir_in should be 0o700 and reject symlinked parent.
        let ptmp = private_tempdir_in(&root).unwrap();
        assert_eq!(
            fs::symlink_metadata(ptmp.path()).unwrap().mode() & 0o777,
            0o700
        );
        assert!(matches!(
            private_tempdir_in(&dir_link),
            Err(SkillsError::UnsafeSymlink { .. })
        ));

        // write_file_atomic rejects symlinked destination (existing or dangling)
        // and leaves outside target untouched.
        let outside_file = outside_dir.join("target.txt");
        fs::write(&outside_file, b"original").unwrap();
        let file_link = root.join("config.toml");
        symlink(&outside_file, &file_link).unwrap();
        assert!(matches!(
            write_file_atomic(&file_link, b"pwned"),
            Err(SkillsError::UnsafeSymlink { .. })
        ));
        assert_eq!(fs::read(&outside_file).unwrap(), b"original");

        let dangling_link = root.join("dangling.toml");
        symlink(outside_dir.join("never-created"), &dangling_link).unwrap();
        assert!(matches!(
            write_file_atomic(&dangling_link, b"pwned"),
            Err(SkillsError::UnsafeSymlink { .. })
        ));
        assert!(!outside_dir.join("never-created").exists());

        // Preserves sanitized permissions when overwriting an existing regular file.
        let existing = root.join("existing.toml");
        fs::write(&existing, b"old").unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o640)).unwrap();
        write_file_atomic(&existing, b"new").unwrap();
        assert_eq!(
            fs::symlink_metadata(&existing).unwrap().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn copy_file_no_follow_sanitized_rejects_symlinks_and_strips_special_bits() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();

        let src = root.join("src.bin");
        fs::write(&src, b"payload").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o4755)).unwrap();

        let dst = root.join("dst.bin");
        copy_file_no_follow_sanitized(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"payload");
        let dst_mode = fs::symlink_metadata(&dst).unwrap().mode();
        assert_eq!(dst_mode & 0o7000, 0);
        assert_eq!(dst_mode & 0o777, 0o755);

        // Symlink source is rejected at open time (O_NOFOLLOW -> ELOOP -> SymlinkRejected).
        let link_src = root.join("link.bin");
        symlink(&src, &link_src).unwrap();
        let dst2 = root.join("dst2.bin");
        assert!(matches!(
            copy_file_no_follow_sanitized(&link_src, &dst2),
            Err(SkillsError::SymlinkRejected { .. })
        ));
        assert!(!dst2.exists());

        // assert_no_symlinks_or_special_bits catches special mode bits and symlinks.
        let check_dir = root.join("staged");
        fs::create_dir_all(&check_dir).unwrap();
        let clean = check_dir.join("ok.txt");
        fs::write(&clean, b"ok").unwrap();
        assert_no_symlinks_or_special_bits(&check_dir).unwrap();

        // Test setuid when the host filesystem/sandbox allows setting it, and
        // always test sticky (0o1755) which is also part of the 0o7000 mask.
        fs::set_permissions(&clean, fs::Permissions::from_mode(0o4755)).unwrap();
        if fs::symlink_metadata(&clean).unwrap().mode() & 0o4000 != 0 {
            assert!(matches!(
                assert_no_symlinks_or_special_bits(&check_dir),
                Err(SkillsError::PrivilegedModeRejected { .. })
            ));
        }
        fs::set_permissions(&clean, fs::Permissions::from_mode(0o1755)).unwrap();
        assert!(matches!(
            assert_no_symlinks_or_special_bits(&check_dir),
            Err(SkillsError::PrivilegedModeRejected { .. })
        ));
        fs::set_permissions(&clean, fs::Permissions::from_mode(0o644)).unwrap();

        symlink(&src, check_dir.join("sneaky-link")).unwrap();
        assert!(matches!(
            assert_no_symlinks_or_special_bits(&check_dir),
            Err(SkillsError::SymlinkRejected { .. })
        ));
    }
}
