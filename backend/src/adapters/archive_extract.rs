//! Unpacking PC game archives (ADR-0024): zip, 7z, tar and tar.gz / .bz2 / .xz / .zst, detected from the first
//! bytes. Pure-Rust decoders; `bsdtar` is only a fallback for the Zip64 archives some readers reject.
//!
//! Every member name and link target is checked ([`crate::domain::archive_format`]) before anything is written, and
//! nothing is ever written through a symlink that an earlier member created. A failed extraction leaves whatever it
//! wrote in `dest`; the caller always extracts into a fresh directory and throws it away on failure.

use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, anyhow, bail};

use crate::domain::archive_format::{ArchiveFormat, SNIFF_LEN, link_stays_inside, safe_components, sniff};
use crate::services::ports::ExtractProgress;

const CHUNK: usize = 1024 * 1024;

pub fn sniff_file(path: &Path) -> anyhow::Result<Option<ArchiveFormat>> {
    let mut head = vec![0u8; SNIFF_LEN];
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut filled = 0;
    while filled < head.len() {
        let n = file.read(&mut head[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(sniff(&head[..filled]))
}

/// A zip is read to its end and every CRC checked (as the download path always did); the other formats only need to
/// be recognisable here, because their extraction fails loudly on corruption.
pub fn verify(path: &Path) -> anyhow::Result<()> {
    match sniff_file(path)? {
        None => bail!("the downloaded file is not a supported archive (zip, 7z, tar, tar.gz, tar.bz2, tar.xz, tar.zst)"),
        Some(ArchiveFormat::Zip) => {
            let file = std::fs::File::open(path)?;
            match zip::ZipArchive::new(file) {
                Ok(mut zip) => {
                    for i in 0..zip.len() {
                        let mut member = zip.by_index(i)?;
                        let name = member.name()?.to_string();
                        std::io::copy(&mut member, &mut std::io::sink())
                            .with_context(|| format!("checking ZIP member {name}"))?;
                    }
                    Ok(())
                }
                // Some Zip64 archives are valid but rejected by this reader; extraction retries with bsdtar.
                Err(e) if bsdtar().is_some() => {
                    tracing::warn!("The zip reader rejected {} ({e}); extraction will try bsdtar", path.display());
                    Ok(())
                }
                Err(e) => Err(anyhow!(e).context("reading the ZIP archive")),
            }
        }
        Some(_) => Ok(()),
    }
}

pub fn extract(archive: &Path, dest: &Path, mut progress: ExtractProgress) -> anyhow::Result<()> {
    let format = sniff_file(archive)?.ok_or_else(|| anyhow!("the downloaded file is not a supported archive"))?;
    std::fs::create_dir_all(dest)?;
    let dest = std::fs::canonicalize(dest)?;
    let size = std::fs::metadata(archive)?.len();
    match format {
        ArchiveFormat::Zip => match extract_zip(archive, &dest, &mut progress) {
            Ok(()) => Ok(()),
            Err(native) => match bsdtar() {
                Some(tool) => {
                    tracing::warn!("Native zip extraction failed ({native:#}); retrying with bsdtar");
                    clear_dir(&dest)?;
                    extract_with_bsdtar(&tool, archive, &dest).with_context(|| format!("native reader: {native:#}"))
                }
                None => Err(native),
            },
        },
        ArchiveFormat::SevenZip => extract_7z(archive, &dest, &mut progress),
        ArchiveFormat::Tar | ArchiveFormat::TarGz | ArchiveFormat::TarBz2 | ArchiveFormat::TarZst => {
            let counter = Arc::new(AtomicU64::new(0));
            let file = CountingReader { inner: std::fs::File::open(archive)?, count: counter.clone() };
            let reader: Box<dyn Read> = match format {
                ArchiveFormat::TarGz => Box::new(flate2::read::MultiGzDecoder::new(file)),
                ArchiveFormat::TarBz2 => Box::new(bzip2::read::MultiBzDecoder::new(file)),
                ArchiveFormat::TarZst => Box::new(
                    ruzstd::decoding::StreamingDecoder::new(file).map_err(|e| anyhow!("reading the zstd stream: {e}"))?,
                ),
                _ => Box::new(file),
            };
            extract_tar(reader, &dest, &mut progress, &counter, size)
        }
        ArchiveFormat::TarXz => {
            // lzma-rs has no streaming reader: decompress to a sibling file, then untar it.
            let tar_path = PathBuf::from(format!("{}.tar.tmp", archive.display()));
            let result = (|| {
                let mut input = std::io::BufReader::new(std::fs::File::open(archive)?);
                let mut output = std::io::BufWriter::new(std::fs::File::create(&tar_path)?);
                lzma_rs::xz_decompress(&mut input, &mut output).map_err(|e| anyhow!("reading the xz stream: {e}"))?;
                output.flush()?;
                let counter = Arc::new(AtomicU64::new(0));
                let tar_size = std::fs::metadata(&tar_path)?.len();
                let file = CountingReader { inner: std::fs::File::open(&tar_path)?, count: counter.clone() };
                extract_tar(Box::new(file), &dest, &mut progress, &counter, tar_size)
            })();
            let _ = std::fs::remove_file(&tar_path);
            result
        }
    }
}

struct CountingReader<R> {
    inner: R,
    count: Arc<AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Fail when any directory above `comps` (inside `dest`) is a symlink: writing through one could leave `dest`.
fn ensure_plain_parents(dest: &Path, comps: &[String]) -> anyhow::Result<PathBuf> {
    let mut path = dest.to_path_buf();
    for (i, part) in comps.iter().enumerate() {
        path.push(part);
        if i + 1 < comps.len() {
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    bail!("archive member {} goes through a symbolic link", comps.join("/"));
                }
            }
        }
    }
    Ok(path)
}

fn make_parent(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn write_file(
    dest: &Path,
    comps: &[String],
    reader: &mut dyn Read,
    mode: Option<u32>,
    mut on_bytes: impl FnMut(u64),
) -> anyhow::Result<()> {
    let target = ensure_plain_parents(dest, comps)?;
    make_parent(&target)?;
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::remove_file(&target)?;
    }
    let mut out = std::fs::File::create(&target).with_context(|| format!("creating {}", target.display()))?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).with_context(|| format!("writing {}", target.display()))?;
        on_bytes(n as u64);
    }
    if let Some(mode) = mode {
        // Keep the exec bits the archive stores; never create a file the user cannot read or write.
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode((mode & 0o777) | 0o600))?;
    }
    Ok(())
}

fn make_dir(dest: &Path, comps: &[String]) -> anyhow::Result<()> {
    let target = ensure_plain_parents(dest, comps)?;
    std::fs::create_dir_all(&target)?;
    Ok(())
}

fn make_symlink(dest: &Path, comps: &[String], link_target: &str) -> anyhow::Result<()> {
    let parent = &comps[..comps.len() - 1];
    if !link_stays_inside(parent, link_target) {
        bail!("archive link {} points outside the game folder ({link_target})", comps.join("/"));
    }
    let target = ensure_plain_parents(dest, comps)?;
    make_parent(&target)?;
    if std::fs::symlink_metadata(&target).is_ok() {
        std::fs::remove_file(&target)?;
    }
    symlink(link_target, &target).with_context(|| format!("creating link {}", target.display()))
}

fn member_components(name: &str) -> anyhow::Result<Vec<String>> {
    safe_components(name).ok_or_else(|| anyhow!("archive member {name:?} would extract outside the game folder"))
}

fn extract_tar(
    reader: Box<dyn Read>,
    dest: &Path,
    progress: &mut ExtractProgress,
    counter: &AtomicU64,
    total: u64,
) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().context("reading the tar archive")? {
        let mut entry = entry.context("reading a tar member")?;
        let name = entry.path()?.to_string_lossy().into_owned();
        let kind = entry.header().entry_type();
        let mode = entry.header().mode().ok();
        let Some(comps) = safe_components(&name) else {
            // The archive's own root entry (`./`) has no components; anything else unsafe is an error.
            if name.trim_matches(|c| c == '.' || c == '/').is_empty() && kind.is_dir() {
                continue;
            }
            bail!("archive member {name:?} would extract outside the game folder");
        };
        match kind {
            t if t.is_dir() => make_dir(dest, &comps)?,
            t if t.is_file() || t == tar::EntryType::Continuous => {
                write_file(dest, &comps, &mut entry, mode, |_| progress(counter.load(Ordering::Relaxed), total))?;
            }
            tar::EntryType::Symlink => {
                let link = entry.link_name()?.ok_or_else(|| anyhow!("link {name} has no target"))?;
                make_symlink(dest, &comps, &link.to_string_lossy())?;
            }
            tar::EntryType::Link => {
                let link = entry.link_name()?.ok_or_else(|| anyhow!("link {name} has no target"))?;
                let source = member_components(&link.to_string_lossy())?;
                let source_path = ensure_plain_parents(dest, &source)?;
                if !std::fs::symlink_metadata(&source_path).is_ok_and(|m| m.is_file()) {
                    bail!("hard link {name} points at {} which is not a file of the archive", link.display());
                }
                let target = ensure_plain_parents(dest, &comps)?;
                make_parent(&target)?;
                let _ = std::fs::remove_file(&target);
                std::fs::hard_link(&source_path, &target)?;
            }
            _ => tracing::debug!("Skipping tar member {name:?} of type {kind:?}"),
        }
        progress(counter.load(Ordering::Relaxed), total);
    }
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path, progress: &mut ExtractProgress) -> anyhow::Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).context("reading the ZIP archive")?;
    let mut total = 0u64;
    for i in 0..zip.len() {
        let member = zip.by_index_raw(i)?;
        member_components(&member.name()?)?;
        total += member.size();
    }
    let mut done = 0u64;
    for i in 0..zip.len() {
        let mut member = zip.by_index(i)?;
        let name = member.name()?.to_string();
        let comps = member_components(&name)?;
        let mode = member.unix_mode();
        if member.is_dir() {
            make_dir(dest, &comps)?;
        } else if mode.is_some_and(|m| m & 0o170000 == 0o120000) {
            let mut target = String::new();
            member.read_to_string(&mut target)?;
            make_symlink(dest, &comps, &target)?;
        } else {
            write_file(dest, &comps, &mut member, mode, |n| {
                done += n;
                progress(done, total);
            })?;
        }
    }
    Ok(())
}

fn extract_7z(archive: &Path, dest: &Path, progress: &mut ExtractProgress) -> anyhow::Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut reader = sevenz_rust2::ArchiveReader::new(file, sevenz_rust2::Password::empty())
        .map_err(|e| anyhow!("reading the 7z archive: {e}"))?;
    let total: u64 = reader.archive().files.iter().map(|f| f.size()).sum();
    let mut done = 0u64;
    let mut failure: Option<anyhow::Error> = None;
    let result = reader.for_each_entries(|entry, data| {
        let step = (|| -> anyhow::Result<()> {
            if entry.is_anti_item() {
                return Ok(());
            }
            let comps = member_components(entry.name())?;
            if entry.is_directory() {
                make_dir(dest, &comps)
            } else {
                write_file(dest, &comps, data, None, |n| {
                    done += n;
                    progress(done, total);
                })
            }
        })();
        match step {
            Ok(()) => Ok(true),
            Err(e) => {
                failure = Some(e);
                Ok(false)
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    result.map_err(|e| anyhow!("extracting the 7z archive: {e}"))
}

fn bsdtar() -> Option<PathBuf> {
    ["/usr/bin/bsdtar", "/usr/local/bin/bsdtar", "/bin/bsdtar"].iter().map(PathBuf::from).find(|p| p.is_file())
}

fn extract_with_bsdtar(tool: &Path, archive: &Path, dest: &Path) -> anyhow::Result<()> {
    let output = std::process::Command::new(tool)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .output()
        .context("running bsdtar")?;
    if !output.status.success() {
        bail!("bsdtar failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    validate_tree(dest, dest, &mut Vec::new())
}

/// After an external extractor: no symlink may point outside `root`.
fn validate_tree(root: &Path, dir: &Path, rel: &mut Vec<String>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let target = std::fs::read_link(entry.path())?;
            if !link_stays_inside(rel, &target.to_string_lossy()) {
                bail!("archive link {} points outside the game folder", entry.path().display());
            }
        } else if kind.is_dir() {
            rel.push(name);
            validate_tree(root, &entry.path(), rel)?;
            rel.pop();
        }
    }
    Ok(())
}

fn clear_dir(dir: &Path) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop() -> ExtractProgress {
        Box::new(|_, _| {})
    }

    fn tar_bytes(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        build(&mut b);
        b.into_inner().unwrap()
    }

    /// Header with the path written raw: the tar builder itself refuses `..` and absolute names.
    fn raw_header(path: &str, size: u64, kind: tar::EntryType) -> tar::Header {
        let mut h = tar::Header::new_gnu();
        h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        h.set_size(size);
        h.set_entry_type(kind);
        h
    }

    fn add_file(b: &mut tar::Builder<Vec<u8>>, path: &str, data: &[u8], mode: u32) {
        let mut h = raw_header(path, data.len() as u64, tar::EntryType::Regular);
        h.set_mode(mode);
        h.set_cksum();
        b.append(&h, data).unwrap();
    }

    fn add_link(b: &mut tar::Builder<Vec<u8>>, path: &str, target: &str, kind: tar::EntryType) {
        let mut h = raw_header(path, 0, kind);
        h.as_old_mut().linkname[..target.len()].copy_from_slice(target.as_bytes());
        h.set_cksum();
        b.append(&h, &[][..]).unwrap();
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn tar_keeps_exec_bits_and_nesting_whatever_the_file_name() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(|b| {
            add_file(b, "Game/Game.sh", b"#!/bin/sh\n", 0o755);
            add_file(b, "Game/game/data.txt", b"x", 0o644);
        });
        let archive = write(tmp.path(), "Queen_Trainer_1.05-linux", &gz(&tar));
        assert_eq!(sniff_file(&archive).unwrap(), Some(ArchiveFormat::TarGz));
        let dest = tmp.path().join("out");
        let seen = Arc::new(AtomicU64::new(0));
        let seen2 = seen.clone();
        extract(&archive, &dest, Box::new(move |done, _| seen2.store(done, Ordering::Relaxed))).unwrap();
        let mode = std::fs::metadata(dest.join("Game/Game.sh")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
        assert_eq!(std::fs::read(dest.join("Game/game/data.txt")).unwrap(), b"x");
        assert!(seen.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn bz2_and_zstd_streams_extract() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(|b| add_file(b, "a/b.txt", b"hello", 0o644));
        let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        enc.write_all(&tar).unwrap();
        let bz = write(tmp.path(), "x.tar.bz2", &enc.finish().unwrap());
        extract(&bz, &tmp.path().join("o1"), noop()).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("o1/a/b.txt")).unwrap(), b"hello");
        let zst = ruzstd::encoding::compress_to_vec(&tar[..], ruzstd::encoding::CompressionLevel::Fastest);
        let zst = write(tmp.path(), "y", &zst);
        assert_eq!(sniff_file(&zst).unwrap(), Some(ArchiveFormat::TarZst));
        extract(&zst, &tmp.path().join("o2"), noop()).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("o2/a/b.txt")).unwrap(), b"hello");
    }

    #[test]
    fn tar_rejects_traversal_absolute_and_escaping_links() {
        for build in [
            Box::new(|b: &mut tar::Builder<Vec<u8>>| add_file(b, "ok/../../evil", b"x", 0o644)) as Box<dyn FnOnce(&mut tar::Builder<Vec<u8>>)>,
            Box::new(|b| add_link(b, "g/link", "../../etc/passwd", tar::EntryType::Symlink)),
            Box::new(|b| add_link(b, "g/link", "/etc/passwd", tar::EntryType::Symlink)),
            Box::new(|b| add_link(b, "g/hl", "nothing", tar::EntryType::Link)),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let archive = write(tmp.path(), "a.tar", &tar_bytes(build));
            let r = extract(&archive, &tmp.path().join("out"), noop());
            assert!(r.is_err());
            assert!(!tmp.path().join("evil").exists());
        }
    }

    #[test]
    fn no_write_goes_through_a_symlink_made_by_an_earlier_member() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(|b| {
            add_link(b, "dir", ".", tar::EntryType::Symlink);
            add_file(b, "dir/../x", b"x", 0o644);
        });
        let archive = write(tmp.path(), "a.tar", &tar);
        assert!(extract(&archive, &tmp.path().join("out"), noop()).is_err());
        let tar = tar_bytes(|b| {
            add_link(b, "dir", "sub", tar::EntryType::Symlink);
            add_file(b, "dir/file", b"x", 0o644);
        });
        let archive = write(tmp.path(), "b.tar", &tar);
        assert!(extract(&archive, &tmp.path().join("out2"), noop()).is_err());
    }

    #[test]
    fn inside_links_are_created() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(|b| {
            add_file(b, "g/lib/real.so", b"so", 0o755);
            add_link(b, "g/lib/link.so", "real.so", tar::EntryType::Symlink);
        });
        let archive = write(tmp.path(), "a.tar", &tar);
        extract(&archive, &tmp.path().join("o"), noop()).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("o/g/lib/link.so")).unwrap(), b"so");
    }

    fn write_zip(path: &Path, members: &[(&str, &[u8], u32)]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data, mode) in members {
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
            z.start_file(*name, opts).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn zip_extracts_flat_layout_with_modes_and_verifies() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("GGGL.zip");
        write_zip(&archive, &[("GGGL.exe", b"MZ", 0o644), ("GGGL_Data/x.dat", b"1", 0o644), ("run.sh", b"#!", 0o755)]);
        verify(&archive).unwrap();
        let out = tmp.path().join("o");
        extract(&archive, &out, noop()).unwrap();
        assert!(out.join("GGGL.exe").is_file() && out.join("GGGL_Data/x.dat").is_file());
        assert_eq!(std::fs::metadata(out.join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
    }

    #[test]
    fn zip_slip_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("evil.zip");
        write_zip(&archive, &[("../../evil.txt", b"x", 0o644)]);
        assert!(extract(&archive, &tmp.path().join("o"), noop()).is_err());
        assert!(!tmp.path().join("evil.txt").exists());
    }

    #[test]
    fn non_archives_and_corrupt_zips_fail_verification() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(verify(&write(tmp.path(), "page", b"<html>502 Bad Gateway</html>")).is_err());
        let archive = tmp.path().join("t.zip");
        write_zip(&archive, &[("a.txt", &[7u8; 5000], 0o644)]);
        let mut bytes = std::fs::read(&archive).unwrap();
        bytes.truncate(bytes.len() - 40);
        let cut = write(tmp.path(), "cut.zip", &bytes);
        if bsdtar().is_none() {
            assert!(verify(&cut).is_err());
        }
        assert!(extract(&write(tmp.path(), "junk", b"nope"), &tmp.path().join("o"), noop()).is_err());
    }

    #[test]
    fn tree_validation_catches_escaping_links() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("a")).unwrap();
        symlink("../../outside", tmp.path().join("a/l")).unwrap();
        assert!(validate_tree(tmp.path(), tmp.path(), &mut Vec::new()).is_err());
        std::fs::remove_file(tmp.path().join("a/l")).unwrap();
        symlink("../x", tmp.path().join("a/l")).unwrap();
        assert!(validate_tree(tmp.path(), tmp.path(), &mut Vec::new()).is_ok());
    }

    #[test]
    fn sevenz_and_xz_extract() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("Game/data")).unwrap();
        std::fs::write(src.join("Game/Kamesutra.exe"), b"MZ").unwrap();
        std::fs::write(src.join("Game/data/a.bin"), b"abc").unwrap();
        let sz = tmp.path().join("k.7z");
        sevenz_rust2::compress_to_path(&src, &sz).unwrap();
        verify(&sz).unwrap();
        extract(&sz, &tmp.path().join("o7"), noop()).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("o7/Game/data/a.bin")).unwrap(), b"abc");
        assert!(tmp.path().join("o7/Game/Kamesutra.exe").is_file());

        let tar = tar_bytes(|b| add_file(b, "g/x.sh", b"#!", 0o755));
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(tar), &mut xz).unwrap();
        let xz = write(tmp.path(), "g.tar.xz", &xz);
        extract(&xz, &tmp.path().join("ox"), noop()).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("ox/g/x.sh")).unwrap(), b"#!");
        assert!(!tmp.path().join("g.tar.xz.tar.tmp").exists());
    }
}
