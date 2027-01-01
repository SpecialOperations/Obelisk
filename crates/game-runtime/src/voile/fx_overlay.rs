//! Obelisk FX automatic Linux-engine runtime overlay.
//!
//! Instead of requiring users to run a terminal script after installing
//! Obelisk FX, this module fetches the runtime overlay published on
//! `SpecialOperations/voile-lkd` (MetalFX Spatial + 2× Frame Generation +
//! Mic Voice Isolation + native clipboard sync + native macOS Full Screen `wsd`,
//! patched `fexdarwin-run`, Neptune 512 MiB / shared-texture / coalescing SHM
//! server & guest DLLs, and Proton-RTSP 11.0 + GStreamer 1.26.2 Wine media +
//! clipboard pack), verifies SHA-256 checksums and Mach-O code
//! signatures, clones the newest installed upstream Voile into `Voile/current`
//! using APFS copy-on-write, applies the overlay, and syncs updated DLLs into
//! existing Linux prefixes.
use super::{DEVELOPMENT, Failure, Install, Offer, UNFINISHED, has_wine, newest};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

const USER_AGENT: &str = "Obelisk-FX";
/// Signed overlay manifest and detached Ed25519 signature published on the
/// latest `SpecialOperations/voile-lkd` GitHub release.
const MANIFEST_URL: &str =
    "https://github.com/SpecialOperations/voile-lkd/releases/latest/download/overlay-manifest.json";
const MANIFEST_SIG_URL: &str = "https://github.com/SpecialOperations/voile-lkd/releases/latest/download/overlay-manifest.json.sig";
/// Domain-separation prefix prepended before Ed25519 signing/verification.
const MANIFEST_DOMAIN: &[u8] = b"obelisk-fx-overlay-manifest-v1\n";
/// Base64 of the 32-byte Ed25519 public key whose private half lives only in
/// the maintainer's local macOS Keychain (`ObeliskFXOverlaySigningKey`).
const MANIFEST_PUBLIC_KEY: &str = "pSMhbgt5jKeLpb6oMmRA4oUiGZ94pf/a/3L5A0DB0Ps=";
/// Supported overlay manifest schema version.
const MANIFEST_FORMAT: u32 = 1;
/// Required HTTPS release download prefix for all overlay assets.
const OVERLAY_RELEASE_BASE: &str =
    "https://github.com/SpecialOperations/voile-lkd/releases/download/";
/// macOS code-signing requirement enforced on every installed arm64 Mach-O
/// overlay binary (Apple Developer ID Team `V2HZFA9C59`).
const MACHO_CODE_REQUIREMENT: &str =
    "=anchor apple generic and certificate leaf[subject.OU] = V2HZFA9C59";
/// Cached signed overlay manifest and its detached signature inside `Voile/`.
/// Both are re-verified against `MANIFEST_PUBLIC_KEY` on every read.
pub(super) const MANIFEST_FILE: &str = "fx-overlay-manifest.json";
pub(super) const MANIFEST_SIG_FILE: &str = "fx-overlay-manifest.json.sig";
/// Marker file inside `Voile/` recording that the player opted in to the
/// optional Proton Experimental runtime.
pub(super) const PROTON_EXPERIMENTAL_OPT_IN: &str = "proton-experimental";
/// Marker file inside `Voile/` recording that the player opted in to the
/// optional Proton-GE runtime.
pub(super) const PROTON_GE_OPT_IN: &str = "proton-ge";
/// Marker file placed inside `Voile/current/` when managed by Obelisk FX.
/// A `Voile/current/` directory without this marker is treated as a manual
/// developer runtime and left untouched.
const STAMP_FILE: &str = ".obelisk-fx-overlay.json";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct OverlayManifest {
    format: u32,
    release: OverlayRelease,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct OverlayAsset {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct OverlayRelease {
    pub tag: String,
    pub wsd: OverlayAsset,
    pub fexdarwin_run: Option<OverlayAsset>,
    pub virgl_render_server: Option<OverlayAsset>,
    pub libvirglrenderer: Option<OverlayAsset>,
    #[serde(default)]
    pub dxmt_native: Option<OverlayAsset>,
    #[serde(default)]
    pub neptune_windows: Option<OverlayAsset>,
    #[serde(default)]
    pub gst_rtsp_root: Option<OverlayAsset>,
    pub wine_media_clipboard: Option<OverlayAsset>,
    #[serde(default)]
    pub proton_experimental: Option<OverlayAsset>,
    #[serde(default)]
    pub proton_ge: Option<OverlayAsset>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct OverlayStamp {
    tag: String,
    /// Checked against the pin. Builds up to 0.7.2 checked an overlay only
    /// against its own release, so what they installed is downloaded again.
    #[serde(default)]
    pinned: bool,
    base_voile: String,
    #[serde(default)]
    proton_experimental: bool,
    #[serde(default)]
    proton_ge: bool,
}

/// The minimum built-in pinned overlay release for this build of Obelisk FX.
/// Used offline and as the anti-downgrade floor for Ed25519-signed live
/// overlay manifests published on `SpecialOperations/voile-lkd`.
fn built_in() -> OverlayRelease {
    const BASE: &str =
        "https://github.com/SpecialOperations/voile-lkd/releases/download/v0.1.24-metalfx";
    OverlayRelease {
        tag: "v0.1.24-metalfx".into(),
        wsd: OverlayAsset {
            url: format!("{BASE}/wsd-arm64"),
            size: 382_672,
            sha256: "dc806f0b81a032a286cd29176a8bbd299a6c5beede5c09ca013abf2ca8b4f57c".into(),
        },
        fexdarwin_run: Some(OverlayAsset {
            url: format!("{BASE}/fexdarwin-run-arm64"),
            size: 4_228_112,
            sha256: "0a5559e86963662f58d2127e4345a9147b5f8138b04b0836c58e8b65b6b2bf37".into(),
        }),
        virgl_render_server: Some(OverlayAsset {
            url: format!("{BASE}/virgl_render_server-arm64"),
            size: 1_648_624,
            sha256: "43f1d8a172c1baa68eb7e0bb149320b3f936bdea58160c839710f98b026099aa".into(),
        }),
        libvirglrenderer: Some(OverlayAsset {
            url: format!("{BASE}/libvirglrenderer.1.dylib-arm64"),
            size: 2_080_192,
            sha256: "9a210cc2c51b5654b3ffa5b9e33c5912739b6d30ac8866179c7588fd7b361fb8".into(),
        }),
        dxmt_native: Some(OverlayAsset {
            url: format!("{BASE}/dxmt-native-arm64"),
            size: 30_180_976,
            sha256: "16b74dd14d766eeebc987fb0c256d7c2aeb6ef2a1e60828b9f743fd1b8761afa".into(),
        }),
        neptune_windows: Some(OverlayAsset {
            url: format!("{BASE}/neptune-windows-x86_64.tar.gz"),
            size: 5_313_793,
            sha256: "6f1f4ccc8659ccd7530982ec1828ca791952d9e4323c5051915cd463ad13c722".into(),
        }),
        gst_rtsp_root: Some(OverlayAsset {
            url: format!("{BASE}/gst-rtsp-root-x86_64.tar.gz"),
            size: 1_401_960,
            sha256: "18b43c40335c67d4046500e277b683846261e22c283fbd0eedae693d4783590f".into(),
        }),
        wine_media_clipboard: Some(OverlayAsset {
            url: format!("{BASE}/wine-media-clipboard-x86_64.tar.gz"),
            size: 5_689_919,
            sha256: "f38a6fbdb1116e0788884f4b3dc16fa40b1289a3cd18a11c24b564d7efbe5688".into(),
        }),
        proton_experimental: Some(OverlayAsset {
            url: format!("{BASE}/wine-proton-experimental-x86_64.tar.gz"),
            size: 153_325_056,
            sha256: "0d2eaa6777c60fd2fced70aba268357492000ec9c5b9a10b888da9e41904beec".into(),
        }),
        proton_ge: Some(OverlayAsset {
            url: format!("{BASE}/wine-proton-ge-x86_64.tar.gz"),
            size: 143_684_127,
            sha256: "0be02e1f4bb5e38c13a8aa0858a8dfbbb4da7883add48b1be3c233d65d3ebd68".into(),
        }),
    }
}

fn tag_version_key(tag: &str) -> Vec<u64> {
    let trimmed = tag.trim_start_matches('v');
    let core = trimmed.split('-').next().unwrap_or(trimmed);
    core.split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

fn disabled() -> bool {
    std::env::var_os("OBELISK_FX_DISABLE_OVERLAY")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Whether `Voile/current` exists and was created/managed by Obelisk FX.
pub(crate) fn is_managed(voile_root: &Path) -> bool {
    read_stamp(&voile_root.join(DEVELOPMENT)).is_some()
}

#[derive(Clone, Copy)]
enum OptionalProton {
    Experimental,
    Ge,
}

impl OptionalProton {
    fn opt_in_file(self) -> &'static str {
        match self {
            Self::Experimental => PROTON_EXPERIMENTAL_OPT_IN,
            Self::Ge => PROTON_GE_OPT_IN,
        }
    }

    fn subdir(self) -> &'static str {
        match self {
            Self::Experimental => "wine-proton-experimental",
            Self::Ge => "wine-proton-ge",
        }
    }

    fn archive_name(self) -> &'static str {
        match self {
            Self::Experimental => "wine-proton-experimental.tar.gz",
            Self::Ge => "wine-proton-ge.tar.gz",
        }
    }

    fn asset(self, release: &OverlayRelease) -> Option<&OverlayAsset> {
        match self {
            Self::Experimental => release.proton_experimental.as_ref(),
            Self::Ge => release.proton_ge.as_ref(),
        }
    }

    fn dir(self, voile_root: &Path) -> PathBuf {
        crate::voile::linux_runtime(voile_root)
            .unwrap_or_else(|| voile_root.join(DEVELOPMENT).join("linux"))
            .join(self.subdir())
    }

    fn enabled(self, voile_root: &Path) -> bool {
        voile_root.join(self.opt_in_file()).is_file()
    }

    fn set_enabled(self, voile_root: &Path, enabled: bool) -> std::io::Result<()> {
        let marker = voile_root.join(self.opt_in_file());
        if enabled {
            fs::create_dir_all(voile_root)?;
            fs::write(marker, b"")
        } else {
            match fs::remove_file(marker) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err),
            }
        }
    }

    fn installed(self, voile_root: &Path) -> bool {
        self.dir(voile_root).join("bin/wine").is_file()
    }

    fn disk_bytes(self, voile_root: &Path) -> u64 {
        let dir = self.dir(voile_root);
        if !dir.join("bin/wine").is_file() {
            return 0;
        }
        dir_size_bytes(&dir)
    }

    fn download_bytes(self, voile_root: &Path) -> u64 {
        let rel = wanted(voile_root);
        self.asset(&rel).map_or(0, |asset| asset.size)
    }

    fn update_stamp(self, voile_root: &Path, installed: bool) {
        let current = voile_root.join(DEVELOPMENT);
        let Some(mut stamp) = read_stamp(&current) else {
            return;
        };
        match self {
            Self::Experimental => stamp.proton_experimental = installed,
            Self::Ge => stamp.proton_ge = installed,
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&stamp) {
            let _ = fs::write(current.join(STAMP_FILE), bytes);
        }
    }

    fn offload(self, voile_root: &Path) -> std::io::Result<u64> {
        let dir = self.dir(voile_root);
        let freed = dir_size_bytes(&dir);
        for candidate in [
            dir,
            voile_root
                .join(DEVELOPMENT)
                .join("linux")
                .join(self.subdir()),
        ] {
            match fs::remove_dir_all(&candidate) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        self.set_enabled(voile_root, false)?;
        self.update_stamp(voile_root, false);
        Ok(freed)
    }

    async fn install(self, voile_root: &Path) -> Result<(), Failure> {
        let _installing = super::INSTALLING.lock().await;
        if self.installed(voile_root) {
            self.set_enabled(voile_root, true)?;
            self.update_stamp(voile_root, true);
            return Ok(());
        }
        let Some(linux_dir) = crate::voile::linux_runtime(voile_root) else {
            // Base Voile is not installed yet; record opt-in so the first overlay
            // install includes this Proton runtime automatically.
            self.set_enabled(voile_root, true)?;
            return Ok(());
        };

        refresh(voile_root).await;
        let rel = wanted(voile_root);
        let asset = self.asset(&rel).ok_or(Failure::Download)?.clone();

        fs::create_dir_all(voile_root)?;
        let work = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempdir_in(voile_root)?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(|_| Failure::Download)?;
        let progress = Install::new();
        let mut received = 0_u64;
        let tarball = download_asset(
            &client,
            &asset,
            work.path(),
            self.archive_name(),
            &progress,
            &mut received,
            asset.size,
        )
        .await?;

        let voile_root = voile_root.to_owned();
        tokio::task::spawn_blocking(move || {
            let staging_parent = tempfile::Builder::new()
                .prefix(UNFINISHED)
                .tempdir_in(&linux_dir)?;
            let staged = staging_parent.path().join(self.subdir());
            fs::create_dir_all(&staged)?;
            let status = std::process::Command::new("/usr/bin/tar")
                .arg("-xzf")
                .arg(&tarball)
                .arg("-C")
                .arg(&staged)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()?;
            if !status.success() || !staged.join("bin/wine").is_file() {
                return Err(Failure::Damaged);
            }
            let dst = linux_dir.join(self.subdir());
            let old = if dst.exists() {
                let old = staging_parent.path().join("old-proton");
                fs::rename(&dst, &old)?;
                Some(old)
            } else {
                None
            };
            if let Err(err) = fs::rename(&staged, &dst) {
                if let Some(old) = old {
                    let _ = fs::rename(old, &dst);
                }
                return Err(err.into());
            }
            drop(staging_parent);
            self.set_enabled(&voile_root, true)?;
            self.update_stamp(&voile_root, true);
            Ok(())
        })
        .await
        .map_err(|_| Failure::Storage)?
    }
}

/// Whether the player opted in to installing and keeping the optional Proton
/// Experimental runtime (off by default).
pub fn proton_experimental_enabled(voile_root: &Path) -> bool {
    OptionalProton::Experimental.enabled(voile_root)
}

/// Records whether the player opted in to the optional Proton Experimental
/// runtime.
pub fn set_proton_experimental_enabled(voile_root: &Path, enabled: bool) -> std::io::Result<()> {
    OptionalProton::Experimental.set_enabled(voile_root, enabled)
}

/// Whether Proton Experimental binaries are currently installed on disk.
pub fn proton_experimental_installed(voile_root: &Path) -> bool {
    OptionalProton::Experimental.installed(voile_root)
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| dir_size_bytes(&entry.path()))
        .sum()
}

/// Bytes occupied on disk by the installed Proton Experimental runtime (0 if
/// not installed).
pub fn proton_experimental_disk_bytes(voile_root: &Path) -> u64 {
    OptionalProton::Experimental.disk_bytes(voile_root)
}

/// Compressed archive size in bytes for the optional Proton Experimental
/// runtime in the current overlay release.
pub fn proton_experimental_download_bytes(voile_root: &Path) -> u64 {
    OptionalProton::Experimental.download_bytes(voile_root)
}

/// Removes the installed Proton Experimental runtime from disk to reclaim
/// storage space and clears the opt-in preference so future overlay updates do
/// not re-download it. Returns the number of bytes freed.
pub fn offload_proton_experimental(voile_root: &Path) -> std::io::Result<u64> {
    OptionalProton::Experimental.offload(voile_root)
}

/// Opts in to Proton Experimental and, if the Linux engine runtime is already
/// installed, downloads and extracts only the Proton Experimental archive right
/// away without re-downloading the rest of Voile.
pub async fn install_proton_experimental(voile_root: &Path) -> Result<(), Failure> {
    OptionalProton::Experimental.install(voile_root).await
}

/// Whether the player opted in to installing and keeping the optional
/// Proton-GE runtime (off by default).
pub fn proton_ge_enabled(voile_root: &Path) -> bool {
    OptionalProton::Ge.enabled(voile_root)
}

/// Records whether the player opted in to the optional Proton-GE runtime.
pub fn set_proton_ge_enabled(voile_root: &Path, enabled: bool) -> std::io::Result<()> {
    OptionalProton::Ge.set_enabled(voile_root, enabled)
}

/// Whether Proton-GE binaries are currently installed on disk.
pub fn proton_ge_installed(voile_root: &Path) -> bool {
    OptionalProton::Ge.installed(voile_root)
}

/// Bytes occupied on disk by the installed Proton-GE runtime (0 if not installed).
pub fn proton_ge_disk_bytes(voile_root: &Path) -> u64 {
    OptionalProton::Ge.disk_bytes(voile_root)
}

/// Compressed archive size in bytes for the optional Proton-GE runtime in the
/// current overlay release.
pub fn proton_ge_download_bytes(voile_root: &Path) -> u64 {
    OptionalProton::Ge.download_bytes(voile_root)
}

/// Removes the installed Proton-GE runtime from disk to reclaim storage space
/// and clears the opt-in preference. Returns the number of bytes freed.
pub fn offload_proton_ge(voile_root: &Path) -> std::io::Result<u64> {
    OptionalProton::Ge.offload(voile_root)
}

/// Opts in to Proton-GE and, if the Linux engine runtime is already installed,
/// downloads and extracts only the Proton-GE archive right away.
pub async fn install_proton_ge(voile_root: &Path) -> Result<(), Failure> {
    OptionalProton::Ge.install(voile_root).await
}

fn read_stamp(current_dir: &Path) -> Option<OverlayStamp> {
    let bytes = fs::read(current_dir.join(STAMP_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_asset_for_tag(asset: &OverlayAsset, expected_prefix: &str) -> bool {
    let Some(filename) = asset.url.strip_prefix(expected_prefix) else {
        return false;
    };
    !filename.is_empty()
        && !filename.contains('/')
        && !filename.contains("..")
        && asset.size > 0
        && is_valid_sha256(&asset.sha256)
}

fn is_valid_release(rel: &OverlayRelease) -> bool {
    if rel.tag.is_empty() || rel.tag.contains('/') || rel.tag.contains("..") {
        return false;
    }
    let prefix = format!("{OVERLAY_RELEASE_BASE}{}/", rel.tag);
    let ok = |a: &OverlayAsset| is_valid_asset_for_tag(a, &prefix);
    ok(&rel.wsd)
        && rel.fexdarwin_run.as_ref().is_none_or(ok)
        && rel.virgl_render_server.as_ref().is_none_or(ok)
        && rel.libvirglrenderer.as_ref().is_none_or(ok)
        && rel.dxmt_native.as_ref().is_none_or(ok)
        && rel.neptune_windows.as_ref().is_none_or(ok)
        && rel.gst_rtsp_root.as_ref().is_none_or(ok)
        && rel.wine_media_clipboard.as_ref().is_none_or(ok)
        && rel.proton_experimental.as_ref().is_none_or(ok)
        && rel.proton_ge.as_ref().is_none_or(ok)
}

fn verify_manifest_signature(
    manifest_bytes: &[u8],
    signature_b64: &[u8],
    public_key_b64: &str,
) -> bool {
    let base64 = base64::engine::general_purpose::STANDARD;
    let (Ok(key), Ok(signature)) = (
        base64.decode(public_key_b64),
        base64.decode(signature_b64.trim_ascii()),
    ) else {
        return false;
    };
    let mut payload = Vec::with_capacity(MANIFEST_DOMAIN.len() + manifest_bytes.len());
    payload.extend_from_slice(MANIFEST_DOMAIN);
    payload.extend_from_slice(manifest_bytes);
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&payload, &signature)
        .is_ok()
}

fn parse_verified_manifest(
    manifest_bytes: &[u8],
    signature_b64: &[u8],
    public_key_b64: &str,
) -> Option<OverlayRelease> {
    if !verify_manifest_signature(manifest_bytes, signature_b64, public_key_b64) {
        return None;
    }
    let manifest: OverlayManifest = serde_json::from_slice(manifest_bytes).ok()?;
    if manifest.format != MANIFEST_FORMAT || !is_valid_release(&manifest.release) {
        return None;
    }
    Some(manifest.release)
}

fn read_verified_manifest_with_key(
    voile_root: &Path,
    public_key_b64: &str,
) -> Option<OverlayRelease> {
    let manifest_bytes = fs::read(voile_root.join(MANIFEST_FILE)).ok()?;
    let sig_bytes = fs::read(voile_root.join(MANIFEST_SIG_FILE)).ok()?;
    parse_verified_manifest(&manifest_bytes, &sig_bytes, public_key_b64)
}

/// The overlay release Obelisk FX wants installed: the Ed25519-verified cached
/// manifest when strictly newer than the built-in pin (and never older than an
/// already-verified installed stamp), else the built-in pin.
pub(crate) fn wanted(voile_root: &Path) -> OverlayRelease {
    wanted_with_key(voile_root, MANIFEST_PUBLIC_KEY)
}

fn wanted_with_key(voile_root: &Path, public_key_b64: &str) -> OverlayRelease {
    let fallback = built_in();
    let installed_verified_key = read_stamp(&voile_root.join(DEVELOPMENT))
        .filter(|s| s.pinned)
        .map(|s| tag_version_key(&s.tag));
    match read_verified_manifest_with_key(voile_root, public_key_b64) {
        Some(cached)
            if tag_version_key(&cached.tag) > tag_version_key(&fallback.tag)
                && installed_verified_key
                    .as_ref()
                    .is_none_or(|cur| tag_version_key(&cached.tag) >= *cur) =>
        {
            cached
        }
        _ => fallback,
    }
}

/// Fetches the latest signed overlay manifest and its detached Ed25519
/// signature from `SpecialOperations/voile-lkd`, verifies the signature
/// against `MANIFEST_PUBLIC_KEY` and enforces monotonic versioning, then
/// caches both files inside `Voile/`. Silently keeps the previous cache or
/// built-in pin on network error, invalid signature, or downgrade attempt.
pub(crate) async fn refresh(voile_root: &Path) {
    if disabled() {
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .https_only(true)
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(12))
        .build()
    else {
        return;
    };
    let fetch = |url: &'static str| {
        let client = client.clone();
        async move {
            client
                .get(url)
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .bytes()
                .await
                .ok()
                .map(|b| b.to_vec())
        }
    };
    let (manifest_bytes, sig_bytes) = tokio::join!(fetch(MANIFEST_URL), fetch(MANIFEST_SIG_URL));
    if let (Some(manifest_bytes), Some(sig_bytes)) = (manifest_bytes, sig_bytes) {
        let _ = store_verified_manifest(
            voile_root,
            &manifest_bytes,
            &sig_bytes,
            MANIFEST_PUBLIC_KEY,
        );
    }
}

fn store_verified_manifest(
    voile_root: &Path,
    manifest_bytes: &[u8],
    sig_bytes: &[u8],
    public_key_b64: &str,
) -> bool {
    let Some(rel) = parse_verified_manifest(manifest_bytes, sig_bytes, public_key_b64) else {
        return false;
    };
    let new_key = tag_version_key(&rel.tag);
    if new_key < tag_version_key(&built_in().tag) {
        return false;
    }
    if let Some(prev) = read_verified_manifest_with_key(voile_root, public_key_b64)
        && new_key < tag_version_key(&prev.tag)
    {
        return false;
    }
    if let Some(stamp) = read_stamp(&voile_root.join(DEVELOPMENT)).filter(|s| s.pinned)
        && new_key < tag_version_key(&stamp.tag)
    {
        return false;
    }
    crate::remote::keep(&voile_root.join(MANIFEST_FILE), manifest_bytes).is_ok()
        && crate::remote::keep(&voile_root.join(MANIFEST_SIG_FILE), sig_bytes).is_ok()
}

/// Whether the Obelisk FX runtime overlay should be installed or updated in
/// `voile_root`.
///
/// - Respects manual developer `Voile/current` installations (no stamp file).
/// - Returns `true` when no `Voile/current` exists yet (once a base Voile
///   release is installed or being installed), or when a managed `Voile/current`
///   is behind the wanted overlay tag or behind the newest installed base Voile.
pub(crate) fn needs_install(voile_root: &Path) -> bool {
    if disabled() {
        return false;
    }
    let current = voile_root.join(DEVELOPMENT);
    let base_name = newest(voile_root, &Offer::read(voile_root))
        .and_then(|(_, path)| path.file_name().map(|n| n.to_string_lossy().into_owned()));

    if has_wine(&current) {
        let Some(stamp) = read_stamp(&current) else {
            // Manual developer runtime (e.g., install-dev.sh or manual script): never clobber.
            return false;
        };
        let wanted = wanted(voile_root);
        let base_matches = base_name.as_deref().is_none_or(|b| b == stamp.base_voile);
        let wsd_present = current.join("linux/engine/wsd").is_file();
        let pe_ok = !proton_experimental_enabled(voile_root)
            || wanted.proton_experimental.is_none()
            || (stamp.proton_experimental && proton_experimental_installed(voile_root));
        let ge_ok = !proton_ge_enabled(voile_root)
            || wanted.proton_ge.is_none()
            || (stamp.proton_ge && proton_ge_installed(voile_root));
        !(stamp.pinned && stamp.tag == wanted.tag && base_matches && wsd_present && pe_ok && ge_ok)
    } else {
        // No Voile/current yet: apply overlay as soon as a base Voile with Linux engine exists.
        base_name.is_some_and(|name| {
            voile_root
                .join(name)
                .join("linux/engine/wsd")
                .is_file()
        })
    }
}

/// Checks whether the base Voile runtime's `runtime.json` matches the Neptune
/// commit our patched `virgl_render_server` / `libvirglrenderer.1.dylib` target.
fn matches_neptune(base_dir: &Path) -> bool {
    let Ok(bytes) = fs::read(base_dir.join("runtime.json")) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let sha = json
        .get("linux")
        .and_then(|l| l.get("neptune"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    sha.starts_with("265be8a")
        || sha.starts_with("be783d9")
        || sha.starts_with("8dbe6c04")
        || sha.starts_with("f26c405")
        || sha.starts_with("852de35")
}

fn has_compatible_wine_ffmpeg(base_dir: &Path) -> bool {
    base_dir.join("linux/wine/lib/wine/x86_64-windows").is_dir()
        && base_dir
            .join("linux/root/usr/lib/x86_64-linux-gnu/libavcodec.so.61")
            .exists()
}

/// Downloads, verifies, and applies the Obelisk FX runtime overlay into
/// `Voile/current`, cloning the newest installed base `Voile/v*` release via
/// APFS copy-on-write and syncing updated Wine DLLs into existing Linux
/// prefixes.
///
/// If a managed `Voile/current` already exists and the network is unavailable
/// when checking/downloading a newer overlay, this returns `Ok(())` so offline
/// play keeps working with the previously installed overlay.
pub(crate) async fn install(
    voile_root: &Path,
    prefixes_root: &Path,
    progress: &Install,
) -> Result<(), Failure> {
    if !needs_install(voile_root) {
        return Ok(());
    }
    let Some((_, base_dir)) = newest(voile_root, &Offer::read(voile_root)) else {
        return Ok(());
    };
    let base_version = base_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or(Failure::Storage)?;
    if !base_dir.join("linux/engine/wsd").is_file() {
        return Ok(());
    }

    let overlay = wanted(voile_root);
    let already_has_managed = is_managed(voile_root);

    let neptune_ok = matches_neptune(&base_dir);
    let want_neptune = neptune_ok
        && overlay.virgl_render_server.is_some()
        && overlay.libvirglrenderer.is_some();
    let want_dxmt_native =
        want_neptune && base_dir.join("linux/graphics").is_dir() && overlay.dxmt_native.is_some();
    let want_neptune_windows =
        neptune_ok && base_dir.join("linux/windows").is_dir() && overlay.neptune_windows.is_some();
    let wine_compat = has_compatible_wine_ffmpeg(&base_dir);
    let want_gst_root = wine_compat && overlay.gst_rtsp_root.is_some();
    let want_wine = wine_compat && overlay.wine_media_clipboard.is_some();
    let want_proton_exp =
        proton_experimental_enabled(voile_root) && overlay.proton_experimental.is_some();
    let want_proton_ge = proton_ge_enabled(voile_root) && overlay.proton_ge.is_some();

    let mut total = overlay.wsd.size;
    if let Some(a) = &overlay.fexdarwin_run {
        total += a.size;
    }
    if want_neptune {
        total += overlay.virgl_render_server.as_ref().unwrap().size;
        total += overlay.libvirglrenderer.as_ref().unwrap().size;
    }
    if want_dxmt_native {
        total += overlay.dxmt_native.as_ref().unwrap().size;
    }
    if want_neptune_windows {
        total += overlay.neptune_windows.as_ref().unwrap().size;
    }
    if want_gst_root {
        total += overlay.gst_rtsp_root.as_ref().unwrap().size;
    }
    if want_wine {
        total += overlay.wine_media_clipboard.as_ref().unwrap().size;
    }
    if want_proton_exp {
        total += overlay.proton_experimental.as_ref().unwrap().size;
    }
    if want_proton_ge {
        total += overlay.proton_ge.as_ref().unwrap().size;
    }
    progress.set_progress(0, total);

    let work = tempfile::Builder::new()
        .prefix(UNFINISHED)
        .tempdir_in(voile_root)?;

    let mut received = 0_u64;
    let downloaded = match download_all(
        &overlay,
        want_neptune,
        want_dxmt_native,
        want_neptune_windows,
        want_gst_root,
        want_wine,
        want_proton_exp,
        want_proton_ge,
        work.path(),
        progress,
        &mut received,
        total,
    )
    .await
    {
        Ok(files) => files,
        Err(Failure::Download) if already_has_managed => {
            // Keep offline play working with the existing managed overlay.
            return Ok(());
        }
        Err(err) => return Err(err),
    };

    let voile_root = voile_root.to_owned();
    let prefixes_root = prefixes_root.to_owned();
    let tag = overlay.tag.clone();
    tokio::task::spawn_blocking(move || {
        apply_staged(
            &voile_root,
            &prefixes_root,
            &base_dir,
            &base_version,
            &tag,
            &downloaded,
        )
    })
    .await
    .map_err(|_| Failure::Storage)?
}

struct DownloadedFiles {
    wsd: PathBuf,
    fexdarwin_run: Option<PathBuf>,
    virgl_render_server: Option<PathBuf>,
    libvirglrenderer: Option<PathBuf>,
    dxmt_native: Option<PathBuf>,
    neptune_windows: Option<PathBuf>,
    gst_rtsp_root: Option<PathBuf>,
    wine_media_clipboard: Option<PathBuf>,
    proton_experimental: Option<PathBuf>,
    proton_ge: Option<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
async fn download_all(
    overlay: &OverlayRelease,
    want_neptune: bool,
    want_dxmt_native: bool,
    want_neptune_windows: bool,
    want_gst_root: bool,
    want_wine: bool,
    want_proton_exp: bool,
    want_proton_ge: bool,
    dir: &Path,
    progress: &Install,
    received: &mut u64,
    total: u64,
) -> Result<DownloadedFiles, Failure> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| Failure::Download)?;

    let wsd = download_asset(&client, &overlay.wsd, dir, "wsd", progress, received, total).await?;
    let fexdarwin_run = match &overlay.fexdarwin_run {
        Some(a) => Some(
            download_asset(&client, a, dir, "fexdarwin-run", progress, received, total).await?,
        ),
        None => None,
    };
    let (virgl_render_server, libvirglrenderer) = if want_neptune {
        let srv = download_asset(
            &client,
            overlay.virgl_render_server.as_ref().unwrap(),
            dir,
            "virgl_render_server",
            progress,
            received,
            total,
        )
        .await?;
        let lib = download_asset(
            &client,
            overlay.libvirglrenderer.as_ref().unwrap(),
            dir,
            "libvirglrenderer.1.dylib",
            progress,
            received,
            total,
        )
        .await?;
        (Some(srv), Some(lib))
    } else {
        (None, None)
    };
    let dxmt_native = if want_dxmt_native {
        let asset = overlay.dxmt_native.as_ref().unwrap();
        let filename = if asset.url.ends_with(".tar.gz") || asset.url.ends_with(".tgz") {
            "dxmt-native.tar.gz"
        } else {
            "dxmt-native"
        };
        Some(download_asset(&client, asset, dir, filename, progress, received, total).await?)
    } else {
        None
    };
    let neptune_windows = if want_neptune_windows {
        Some(
            download_asset(
                &client,
                overlay.neptune_windows.as_ref().unwrap(),
                dir,
                "neptune-windows.tar.gz",
                progress,
                received,
                total,
            )
            .await?,
        )
    } else {
        None
    };
    let gst_rtsp_root = if want_gst_root {
        Some(
            download_asset(
                &client,
                overlay.gst_rtsp_root.as_ref().unwrap(),
                dir,
                "gst-rtsp-root.tar.gz",
                progress,
                received,
                total,
            )
            .await?,
        )
    } else {
        None
    };
    let wine_media_clipboard = if want_wine {
        Some(
            download_asset(
                &client,
                overlay.wine_media_clipboard.as_ref().unwrap(),
                dir,
                "wine-media-clipboard.tar.gz",
                progress,
                received,
                total,
            )
            .await?,
        )
    } else {
        None
    };

    let proton_experimental = if want_proton_exp {
        Some(
            download_asset(
                &client,
                overlay.proton_experimental.as_ref().unwrap(),
                dir,
                "wine-proton-experimental.tar.gz",
                progress,
                received,
                total,
            )
            .await?,
        )
    } else {
        None
    };

    let proton_ge = if want_proton_ge {
        Some(
            download_asset(
                &client,
                overlay.proton_ge.as_ref().unwrap(),
                dir,
                "wine-proton-ge.tar.gz",
                progress,
                received,
                total,
            )
            .await?,
        )
    } else {
        None
    };

    Ok(DownloadedFiles {
        wsd,
        fexdarwin_run,
        virgl_render_server,
        libvirglrenderer,
        dxmt_native,
        neptune_windows,
        gst_rtsp_root,
        wine_media_clipboard,
        proton_experimental,
        proton_ge,
    })
}

async fn download_asset(
    client: &reqwest::Client,
    asset: &OverlayAsset,
    dir: &Path,
    filename: &str,
    progress: &Install,
    received: &mut u64,
    total: u64,
) -> Result<PathBuf, Failure> {
    let mut response = progress
        .cancellable(client.get(&asset.url).send())
        .await?
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| Failure::Download)?;
    let path = dir.join(filename);
    let mut file = fs::File::create(&path)?;
    let mut digest = Sha256::new();
    let mut size = 0_u64;
    while let Some(bytes) = progress
        .cancellable(response.chunk())
        .await?
        .map_err(|_| Failure::Download)?
    {
        size += bytes.len() as u64;
        if size > asset.size {
            return Err(Failure::Damaged);
        }
        digest.update(&bytes);
        file.write_all(&bytes)?;
        *received += bytes.len() as u64;
        progress.set_progress(*received, total);
    }
    if size != asset.size || format!("{:x}", digest.finalize()) != asset.sha256 {
        return Err(Failure::Damaged);
    }
    Ok(path)
}

fn run_cmd(program: &str, args: &[&Path]) -> Result<(), Failure> {
    let status = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    status.success().then_some(()).ok_or(Failure::Damaged)
}

fn verify_macho_codesign(path: &Path) -> Result<(), Failure> {
    let status = std::process::Command::new("/usr/bin/codesign")
        .arg("--verify")
        .arg("-R")
        .arg(MACHO_CODE_REQUIREMENT)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        return Err(Failure::Damaged);
    }
    Ok(())
}

fn install_macho(src: &Path, dst: &Path, verify_codesign: bool) -> Result<(), Failure> {
    fs::set_permissions(src, fs::Permissions::from_mode(0o755))?;
    if verify_codesign {
        verify_macho_codesign(src)?;
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dst)?;
    fs::set_permissions(dst, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn is_gzip_archive(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return true;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).is_ok() && magic == [0x1f, 0x8b]
}

fn ensure_symlink(link: &Path, target: &str) -> std::io::Result<()> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::symlink_metadata(link) {
        Ok(meta) => {
            if meta.file_type().is_symlink()
                && fs::read_link(link).is_ok_and(|cur| cur == Path::new(target))
            {
                return Ok(());
            }
            if meta.is_dir() {
                fs::remove_dir_all(link)?;
            } else {
                fs::remove_file(link)?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    std::os::unix::fs::symlink(target, link)
}

fn install_dxmt_native_framework(
    voile_root: &Path,
    staged: &Path,
    src: &Path,
    verify_codesign: bool,
) -> Result<(), Failure> {
    let fw_root = staged.join("linux/graphics/dxmt-native.framework");
    let fw_bin = fw_root.join("Versions/A/dxmt-native");
    if is_gzip_archive(src) {
        let unpack = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempdir_in(voile_root)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(src)
            .arg("-C")
            .arg(unpack.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
        let nested_fw = unpack.path().join("dxmt-native.framework");
        let nested_bin = nested_fw.join("Versions/A/dxmt-native");
        let direct_bin = unpack.path().join("Versions/A/dxmt-native");
        let contents_bin = unpack.path().join("Contents/Versions/A/dxmt-native");
        let flat_bin = unpack.path().join("dxmt-native");
        if nested_bin.is_file() {
            fs::set_permissions(&nested_bin, fs::Permissions::from_mode(0o755))?;
            if verify_codesign {
                verify_macho_codesign(&nested_bin)?;
            }
            fs::create_dir_all(&fw_root)?;
            run_cmd("/usr/bin/ditto", &[nested_fw.as_path(), fw_root.as_path()])?;
        } else if direct_bin.is_file() {
            fs::set_permissions(&direct_bin, fs::Permissions::from_mode(0o755))?;
            if verify_codesign {
                verify_macho_codesign(&direct_bin)?;
            }
            fs::create_dir_all(&fw_root)?;
            run_cmd("/usr/bin/ditto", &[unpack.path(), fw_root.as_path()])?;
        } else if contents_bin.is_file() {
            install_macho(&contents_bin, &fw_bin, verify_codesign)?;
        } else if flat_bin.is_file() {
            install_macho(&flat_bin, &fw_bin, verify_codesign)?;
        } else {
            return Err(Failure::Damaged);
        }
    } else {
        install_macho(src, &fw_bin, verify_codesign)?;
    }
    fs::set_permissions(&fw_bin, fs::Permissions::from_mode(0o755))?;
    ensure_symlink(&fw_root.join("Versions/Current"), "A")?;
    ensure_symlink(&fw_root.join("dxmt-native"), "Versions/Current/dxmt-native")?;
    Ok(())
}

fn apply_staged(
    voile_root: &Path,
    prefixes_root: &Path,
    base_dir: &Path,
    base_version: &str,
    tag: &str,
    files: &DownloadedFiles,
) -> Result<(), Failure> {
    apply_staged_inner(voile_root, prefixes_root, base_dir, base_version, tag, files, true)
}

fn apply_staged_inner(
    voile_root: &Path,
    prefixes_root: &Path,
    base_dir: &Path,
    base_version: &str,
    tag: &str,
    files: &DownloadedFiles,
    verify_codesign: bool,
) -> Result<(), Failure> {
    let staging_parent = tempfile::Builder::new()
        .prefix(UNFINISHED)
        .tempdir_in(voile_root)?;
    let staged = staging_parent.path().join("current");

    // Clone base Voile with APFS copy-on-write (instant, near-zero extra disk space).
    let status = std::process::Command::new("/bin/cp")
        .arg("-cRP")
        .arg(base_dir)
        .arg(&staged)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        // Fallback if filesystem does not support APFS clonefile (e.g. non-APFS volume).
        run_cmd("/bin/cp", &[Path::new("-RP"), base_dir, &staged])?;
    }

    install_macho(&files.wsd, &staged.join("linux/engine/wsd"), verify_codesign)?;
    if let Some(fex) = &files.fexdarwin_run {
        install_macho(fex, &staged.join("linux/engine/fexdarwin-run"), verify_codesign)?;
    }
    if let (Some(srv), Some(lib)) = (&files.virgl_render_server, &files.libvirglrenderer) {
        install_macho(
            srv,
            &staged.join("linux/graphics/libexec/virgl_render_server"),
            verify_codesign,
        )?;
        install_macho(
            lib,
            &staged.join("linux/graphics/lib/libvirglrenderer.1.dylib"),
            verify_codesign,
        )?;
    }
    if let Some(dxmt) = &files.dxmt_native {
        install_dxmt_native_framework(voile_root, &staged, dxmt, verify_codesign)?;
    }
    if let Some(tarball) = &files.neptune_windows {
        let unpack = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempdir_in(voile_root)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tarball)
            .arg("-C")
            .arg(unpack.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
        let win_dst = staged.join("linux/windows");
        fs::create_dir_all(&win_dst)?;
        run_cmd("/usr/bin/ditto", &[unpack.path(), &win_dst])?;
    }
    if let Some(tarball) = &files.gst_rtsp_root {
        let unpack = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempdir_in(voile_root)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tarball)
            .arg("-C")
            .arg(unpack.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
        let root_dst = staged.join("linux/root");
        run_cmd("/usr/bin/ditto", &[unpack.path(), &root_dst])?;
        // Bump mtimes on plugins that dlopen libsoup-3.0.so.0 so any cached GStreamer
        // registry re-probes them immediately.
        for plugin in ["libgstsoup.so", "libgstadaptivedemux2.so"] {
            let p = root_dst
                .join("usr/lib/x86_64-linux-gnu/gstreamer-1.0")
                .join(plugin);
            if p.is_file() {
                let _ = std::process::Command::new("/usr/bin/touch").arg(&p).status();
            }
        }
    }
    crate::wine::linux_engine::ensure_guest_ipv4_preference(&staged.join("linux/root"));

    let mut unpacked_wine: Option<tempfile::TempDir> = None;
    if let Some(tarball) = &files.wine_media_clipboard {
        let unpack = tempfile::Builder::new()
            .prefix(UNFINISHED)
            .tempdir_in(voile_root)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tarball)
            .arg("-C")
            .arg(unpack.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
        let wine_dst = staged.join("linux/wine");
        run_cmd("/usr/bin/ditto", &[unpack.path(), &wine_dst])?;
        // Bump wine.inf mtime so Wine automatically runs wineboot -u on existing prefixes.
        let wine_inf = wine_dst.join("share/wine/wine.inf");
        if wine_inf.is_file() {
            let _ = std::process::Command::new("/usr/bin/touch")
                .arg(&wine_inf)
                .status();
        }
        unpacked_wine = Some(unpack);
    }

    if let Some(tarball) = &files.proton_experimental {
        let proton_dst = staged.join("linux/wine-proton-experimental");
        if proton_dst.exists() {
            fs::remove_dir_all(&proton_dst)?;
        }
        fs::create_dir_all(&proton_dst)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tarball)
            .arg("-C")
            .arg(&proton_dst)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
    }

    if let Some(tarball) = &files.proton_ge {
        let proton_dst = staged.join("linux/wine-proton-ge");
        if proton_dst.exists() {
            fs::remove_dir_all(&proton_dst)?;
        }
        fs::create_dir_all(&proton_dst)?;
        let status = std::process::Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(tarball)
            .arg("-C")
            .arg(&proton_dst)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            return Err(Failure::Damaged);
        }
    }

    let stamp = OverlayStamp {
        tag: tag.to_owned(),
        pinned: true,
        base_voile: base_version.to_owned(),
        proton_experimental: files.proton_experimental.is_some(),
        proton_ge: files.proton_ge.is_some(),
    };
    fs::write(
        staged.join(STAMP_FILE),
        serde_json::to_vec_pretty(&stamp).map_err(|_| Failure::Storage)?,
    )?;

    // Swap staged directory into Voile/current cleanly.
    let current = voile_root.join(DEVELOPMENT);
    let old = if current.exists() {
        let old = staging_parent.path().join("old-current");
        fs::rename(&current, &old)?;
        Some(old)
    } else {
        None
    };
    if let Err(err) = fs::rename(&staged, &current) {
        if let Some(old) = old {
            let _ = fs::rename(old, &current);
        }
        return Err(err.into());
    }
    drop(staging_parent);

    // Sync updated DLLs directly into existing Linux prefixes so they take effect immediately.
    if let Some(unpack) = unpacked_wine {
        sync_linux_prefixes(prefixes_root, unpack.path());
    }
    Ok(())
}

fn sync_linux_prefixes(prefixes_root: &Path, wine_pack: &Path) {
    let Ok(entries) = fs::read_dir(prefixes_root) else {
        return;
    };
    let src64 = wine_pack.join("lib/wine/x86_64-windows");
    let src32 = wine_pack.join("lib/wine/i386-windows");
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().ends_with("-linux") {
            continue;
        }
        // Clear any stale GStreamer plugin registry cache so newly added libsoup/TLS/plugins are probed.
        let gst_cache = entry.path().join(".cache/gstreamer-1.0");
        if let Ok(cache_entries) = fs::read_dir(&gst_cache) {
            for cache_file in cache_entries.flatten() {
                let fname = cache_file.file_name();
                let s = fname.to_string_lossy();
                if s.starts_with("registry") && s.ends_with(".bin") {
                    let _ = fs::remove_file(cache_file.path());
                }
            }
        }
        let prefix = entry.path().join("prefix");
        let sys32 = prefix.join("drive_c/windows/system32");
        if sys32.is_dir() {
            copy_dir_files(&src64, &sys32);
        }
        let syswow64 = prefix.join("drive_c/windows/syswow64");
        if syswow64.is_dir() {
            copy_dir_files(&src32, &syswow64);
        }
    }
}

fn copy_dir_files(src: &Path, dst: &Path) {
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let _ = fs::copy(&path, dst.join(entry.file_name()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_base_voile(root: &Path, version: &str) -> PathBuf {
        let base = root.join(version);
        fs::create_dir_all(base.join("bin")).unwrap();
        fs::write(base.join("bin/wine"), "wine").unwrap();
        fs::create_dir_all(base.join("linux/engine")).unwrap();
        fs::write(base.join("linux/engine/wsd"), "stock-wsd").unwrap();
        fs::write(base.join("linux/engine/fexdarwin-run"), "stock-fex").unwrap();
        fs::create_dir_all(base.join("linux/wine/bin")).unwrap();
        fs::write(base.join("linux/wine/bin/wine"), "wine").unwrap();
        fs::create_dir_all(base.join("linux/wine/lib/wine/x86_64-windows")).unwrap();
        fs::create_dir_all(base.join("linux/wine/share/wine")).unwrap();
        fs::write(base.join("linux/wine/share/wine/wine.inf"), "orig").unwrap();
        fs::create_dir_all(base.join("linux/graphics/libexec")).unwrap();
        fs::create_dir_all(base.join("linux/graphics/lib")).unwrap();
        fs::create_dir_all(base.join("linux/root/usr/lib/x86_64-linux-gnu")).unwrap();
        fs::write(
            base.join("linux/root/usr/lib/x86_64-linux-gnu/libavcodec.so.61"),
            "ffmpeg",
        )
        .unwrap();
        fs::write(
            base.join("runtime.json"),
            format!(
                r#"{{"version":"{version}","contract":1,"linux":{{"neptune":"265be8af1786"}}}}"#
            ),
        )
        .unwrap();
        base
    }

    #[test]
    fn built_in_release_has_valid_urls_and_checksums() {
        let rel = built_in();
        assert!(is_valid_release(&rel));
        for asset in [
            Some(&rel.wsd),
            rel.fexdarwin_run.as_ref(),
            rel.virgl_render_server.as_ref(),
            rel.libvirglrenderer.as_ref(),
            rel.dxmt_native.as_ref(),
            rel.neptune_windows.as_ref(),
            rel.gst_rtsp_root.as_ref(),
            rel.wine_media_clipboard.as_ref(),
            rel.proton_experimental.as_ref(),
            rel.proton_ge.as_ref(),
        ] {
            let asset = asset.expect("the pin names every asset");
            assert!(asset.url.starts_with(OVERLAY_RELEASE_BASE));
            assert!(asset.size > 0);
            assert_eq!(asset.sha256.len(), 64, "{}", asset.url);
            assert!(asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_eq!(rel.tag, "v0.1.24-metalfx");
        assert!(rel.dxmt_native.is_some());
        assert!(rel.neptune_windows.is_some());
        assert!(rel.gst_rtsp_root.is_some());
        assert!(rel.proton_experimental.is_some());
        assert!(rel.proton_ge.is_some());
    }

    #[test]
    fn needs_install_respects_manual_dev_runtime_and_detects_updates() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        fake_base_voile(&root, "v26.3.0-26");

        // No current yet -> needs install.
        assert!(needs_install(&root));

        // Manual current without stamp -> leave untouched.
        fs::create_dir_all(root.join("current/bin")).unwrap();
        fs::write(root.join("current/bin/wine"), "dev-wine").unwrap();
        assert!(!needs_install(&root));
        assert!(!is_managed(&root));

        // Managed current with old tag -> needs update.
        fs::create_dir_all(root.join("current/linux/engine")).unwrap();
        fs::write(root.join("current/linux/engine/wsd"), "old-wsd").unwrap();
        fs::write(
            root.join("current").join(STAMP_FILE),
            r#"{"tag":"v0.1.2-metalfx","base_voile":"v26.3.0-26"}"#,
        )
        .unwrap();
        assert!(is_managed(&root));
        assert!(needs_install(&root));

        // Managed current matching wanted tag & base_voile -> up to date.
        fs::write(
            root.join("current").join(STAMP_FILE),
            format!(
                r#"{{"tag":"{}","pinned":true,"base_voile":"v26.3.0-26"}}"#,
                built_in().tag
            ),
        )
        .unwrap();
        assert!(!needs_install(&root));

        // Newer upstream base Voile installed -> needs re-apply on top of newer base.
        fake_base_voile(&root, "v26.3.0-27");
        assert!(needs_install(&root));
    }

    /// Builds up to 0.7.2 kept the latest `voile-lkd` release here and
    /// installed it, with the checksums that release published for itself.
    #[test]
    fn a_feed_kept_by_an_older_build_changes_nothing_and_goes_away() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        fake_base_voile(&root, "v26.3.0-26");
        fs::create_dir_all(root.join("current/bin")).unwrap();
        fs::create_dir_all(root.join("current/linux/engine")).unwrap();
        fs::write(root.join("current/bin/wine"), "wine").unwrap();
        fs::write(root.join("current/linux/engine/wsd"), "wsd").unwrap();
        fs::write(
            root.join("current").join(STAMP_FILE),
            format!(r#"{{"tag":"{}","pinned":true,"base_voile":"v26.3.0-26"}}"#, built_in().tag),
        )
        .unwrap();
        let feed = root.join("fx-overlay-feed.json");
        let mut newer = built_in();
        newer.tag = "v9.9.9-metalfx".into();
        fs::write(&feed, serde_json::to_vec(&newer).unwrap()).unwrap();

        assert!(!needs_install(&root));
        // The same tag, when an older build installed it.
        fs::write(
            root.join("current").join(STAMP_FILE),
            format!(r#"{{"tag":"{}","base_voile":"v26.3.0-26"}}"#, built_in().tag),
        )
        .unwrap();
        assert!(needs_install(&root));
        crate::voile::remove_replaced(&root);
        assert!(!feed.exists());
    }

    #[test]
    fn apply_staged_clones_overlays_and_syncs_existing_linux_prefixes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        let prefixes = tmp.path().join("Prefixes");
        let base = fake_base_voile(&root, "v26.3.0-26");

        let sys32 = prefixes.join("steam-438100-windows-linux/prefix/drive_c/windows/system32");
        let syswow64 = prefixes.join("steam-438100-windows-linux/prefix/drive_c/windows/syswow64");
        fs::create_dir_all(&sys32).unwrap();
        fs::create_dir_all(&syswow64).unwrap();

        let dl = tmp.path().join("dl");
        fs::create_dir_all(&dl).unwrap();
        let wsd = dl.join("wsd");
        let fex = dl.join("fexdarwin-run");
        fs::write(&wsd, "new-wsd").unwrap();
        fs::write(&fex, "new-fex").unwrap();

        // Build a tiny fake wine-media-clipboard tarball.
        let pack_src = tmp.path().join("pack-src");
        fs::create_dir_all(pack_src.join("lib/wine/x86_64-windows")).unwrap();
        fs::create_dir_all(pack_src.join("lib/wine/i386-windows")).unwrap();
        fs::create_dir_all(pack_src.join("share/wine")).unwrap();
        fs::write(pack_src.join("lib/wine/x86_64-windows/winedmo.dll"), "dmo64").unwrap();
        fs::write(pack_src.join("lib/wine/i386-windows/winedmo.dll"), "dmo32").unwrap();
        fs::write(pack_src.join("share/wine/wine.inf"), "updated-inf").unwrap();
        let tarball = dl.join("wine-media-clipboard.tar.gz");
        let status = std::process::Command::new("/usr/bin/tar")
            .args(["-czf", tarball.to_str().unwrap(), "-C", pack_src.to_str().unwrap(), "."])
            .status()
            .unwrap();
        assert!(status.success());

        // Build a tiny fake neptune-windows tarball.
        let npt_src = tmp.path().join("npt-src");
        fs::create_dir_all(&npt_src).unwrap();
        fs::write(npt_src.join("d3d11.dll"), "neptune-d3d11").unwrap();
        let npt_tarball = dl.join("neptune-windows.tar.gz");
        let status = std::process::Command::new("/usr/bin/tar")
            .args([
                "-czf",
                npt_tarball.to_str().unwrap(),
                "-C",
                npt_src.to_str().unwrap(),
                "d3d11.dll",
            ])
            .status()
            .unwrap();
        assert!(status.success());

        let gst_cache = prefixes.join("steam-438100-windows-linux/.cache/gstreamer-1.0");
        fs::create_dir_all(&gst_cache).unwrap();
        let stale_reg = gst_cache.join("registry.x86_64.bin");
        fs::write(&stale_reg, "stale").unwrap();

        // Build a tiny fake gst-rtsp-root tarball.
        let gst_src = tmp.path().join("gst-src");
        fs::create_dir_all(gst_src.join("usr/lib/x86_64-linux-gnu/gio/modules")).unwrap();
        fs::write(
            gst_src.join("usr/lib/x86_64-linux-gnu/gio/modules/libgiognutls.so"),
            "tls",
        )
        .unwrap();
        let gst_tarball = dl.join("gst-rtsp-root.tar.gz");
        let status = std::process::Command::new("/usr/bin/tar")
            .args(["-czf", gst_tarball.to_str().unwrap(), "-C", gst_src.to_str().unwrap(), "."])
            .status()
            .unwrap();
        assert!(status.success());

        let files = DownloadedFiles {
            wsd,
            fexdarwin_run: Some(fex),
            virgl_render_server: None,
            libvirglrenderer: None,
            dxmt_native: None,
            neptune_windows: Some(npt_tarball),
            gst_rtsp_root: Some(gst_tarball),
            wine_media_clipboard: Some(tarball),
            proton_experimental: None,
            proton_ge: None,
        };
        apply_staged_inner(&root, &prefixes, &base, "v26.3.0-26", &built_in().tag, &files, false)
            .unwrap();

        assert_eq!(
            fs::read_to_string(root.join("current/linux/engine/wsd")).unwrap(),
            "new-wsd"
        );
        assert_eq!(
            fs::read_to_string(root.join("current/linux/engine/fexdarwin-run")).unwrap(),
            "new-fex"
        );
        assert_eq!(
            fs::read_to_string(root.join("current/linux/windows/d3d11.dll")).unwrap(),
            "neptune-d3d11"
        );
        assert_eq!(
            fs::read_to_string(
                root.join("current/linux/root/usr/lib/x86_64-linux-gnu/gio/modules/libgiognutls.so")
            )
            .unwrap(),
            "tls"
        );
        assert!(!stale_reg.exists());
        assert_eq!(
            fs::read_to_string(root.join("current/linux/wine/lib/wine/x86_64-windows/winedmo.dll"))
                .unwrap(),
            "dmo64"
        );
        assert_eq!(fs::read_to_string(sys32.join("winedmo.dll")).unwrap(), "dmo64");
        assert_eq!(fs::read_to_string(syswow64.join("winedmo.dll")).unwrap(), "dmo32");
        assert!(!needs_install(&root));
    }

    #[test]
    fn proton_experimental_is_opt_in_and_offloads_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        fake_base_voile(&root, "v26.3.0-26");

        // Opt-in is OFF by default.
        assert!(!proton_experimental_enabled(&root));
        assert!(!proton_experimental_installed(&root));
        assert_eq!(proton_experimental_disk_bytes(&root), 0);
        assert!(proton_experimental_download_bytes(&root) > 0);

        // Managed current without Proton Experimental is up-to-date while opt-in is OFF.
        fs::create_dir_all(root.join("current/bin")).unwrap();
        fs::write(root.join("current/bin/wine"), "wine").unwrap();
        fs::create_dir_all(root.join("current/linux/engine")).unwrap();
        fs::write(root.join("current/linux/engine/wsd"), "wsd").unwrap();
        fs::write(root.join("current/linux/engine/fexdarwin-run"), "fex").unwrap();
        fs::create_dir_all(root.join("current/linux/wine/bin")).unwrap();
        fs::write(root.join("current/linux/wine/bin/wine"), "wine").unwrap();
        fs::write(
            root.join("current").join(STAMP_FILE),
            format!(
                r#"{{"tag":"{}","pinned":true,"base_voile":"v26.3.0-26","proton_experimental":false}}"#,
                built_in().tag
            ),
        )
        .unwrap();
        assert!(!needs_install(&root));

        // Turning opt-in ON marks the overlay as needing Proton Experimental.
        set_proton_experimental_enabled(&root, true).unwrap();
        assert!(proton_experimental_enabled(&root));
        assert!(needs_install(&root));

        // Simulate Proton Experimental being installed on disk.
        let pe = root.join("current/linux/wine-proton-experimental");
        fs::create_dir_all(pe.join("bin")).unwrap();
        fs::write(pe.join("bin/wine"), vec![0u8; 4096]).unwrap();
        fs::write(pe.join("extra.bin"), vec![1u8; 8192]).unwrap();
        OptionalProton::Experimental.update_stamp(&root, true);
        assert!(proton_experimental_installed(&root));
        assert_eq!(proton_experimental_disk_bytes(&root), 4096 + 8192);
        assert!(!needs_install(&root));

        // Offloading removes the directory, disables opt-in, updates stamp, and keeps needs_install false.
        let freed = offload_proton_experimental(&root).unwrap();
        assert_eq!(freed, 4096 + 8192);
        assert!(!proton_experimental_installed(&root));
        assert!(!proton_experimental_enabled(&root));
        assert_eq!(proton_experimental_disk_bytes(&root), 0);
        assert!(!pe.exists());
        assert!(!needs_install(&root));
        assert!(!read_stamp(&root.join("current")).unwrap().proton_experimental);
    }

    #[test]
    fn matches_neptune_accepts_voile_v26_3_0_27() {
        let tmp = tempfile::tempdir().unwrap();
        let v26 = fake_base_voile(tmp.path(), "v26.3.0-26");
        assert!(matches_neptune(&v26));

        let v27 = tmp.path().join("v26.3.0-27");
        fs::create_dir_all(&v27).unwrap();
        fs::write(
            v27.join("runtime.json"),
            r#"{"version":"v26.3.0-27","contract":1,"linux":{"neptune":"8dbe6c0412345678"}}"#,
        )
        .unwrap();
        assert!(matches_neptune(&v27));

        let unknown = tmp.path().join("v26.3.0-99");
        fs::create_dir_all(&unknown).unwrap();
        fs::write(
            unknown.join("runtime.json"),
            r#"{"version":"v26.3.0-99","contract":1,"linux":{"neptune":"deadbeef0000"}}"#,
        )
        .unwrap();
        assert!(!matches_neptune(&unknown));
    }

    #[test]
    fn apply_staged_overlays_dxmt_native_raw_and_bundle_tarball() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        let prefixes = tmp.path().join("Prefixes");
        let base = fake_base_voile(&root, "v26.3.0-27");
        fs::write(
            base.join("runtime.json"),
            r#"{"version":"v26.3.0-27","contract":1,"linux":{"neptune":"8dbe6c041234"}}"#,
        )
        .unwrap();

        let dl = tmp.path().join("dl");
        fs::create_dir_all(&dl).unwrap();
        let wsd = dl.join("wsd");
        let dxmt_raw = dl.join("dxmt-native");
        fs::write(&wsd, "new-wsd").unwrap();
        fs::write(&dxmt_raw, "custom-dxmt-raw").unwrap();

        let files_raw = DownloadedFiles {
            wsd: wsd.clone(),
            fexdarwin_run: None,
            virgl_render_server: None,
            libvirglrenderer: None,
            dxmt_native: Some(dxmt_raw),
            neptune_windows: None,
            gst_rtsp_root: None,
            wine_media_clipboard: None,
            proton_experimental: None,
            proton_ge: None,
        };
        apply_staged_inner(&root, &prefixes, &base, "v26.3.0-27", &built_in().tag, &files_raw, false)
            .unwrap();
        let fw = root.join("current/linux/graphics/dxmt-native.framework");
        assert_eq!(fs::read_to_string(fw.join("Versions/A/dxmt-native")).unwrap(), "custom-dxmt-raw");
        assert_eq!(fs::read_link(fw.join("Versions/Current")).unwrap(), Path::new("A"));
        assert_eq!(
            fs::read_link(fw.join("dxmt-native")).unwrap(),
            Path::new("Versions/Current/dxmt-native")
        );

        let bundle_src = tmp.path().join("dxmt-bundle-src");
        fs::create_dir_all(bundle_src.join("Contents/Versions/A")).unwrap();
        fs::write(bundle_src.join("Contents/Versions/A/dxmt-native"), "custom-dxmt-contents").unwrap();
        let dxmt_tar = dl.join("dxmt-native.tar.gz");
        let status = std::process::Command::new("/usr/bin/tar")
            .args(["-czf", dxmt_tar.to_str().unwrap(), "-C", bundle_src.to_str().unwrap(), "."])
            .status()
            .unwrap();
        assert!(status.success());

        let files_tar = DownloadedFiles {
            wsd,
            fexdarwin_run: None,
            virgl_render_server: None,
            libvirglrenderer: None,
            dxmt_native: Some(dxmt_tar),
            neptune_windows: None,
            gst_rtsp_root: None,
            wine_media_clipboard: None,
            proton_experimental: None,
            proton_ge: None,
        };
        apply_staged_inner(&root, &prefixes, &base, "v26.3.0-27", &built_in().tag, &files_tar, false)
            .unwrap();
        assert_eq!(
            fs::read_to_string(fw.join("Versions/A/dxmt-native")).unwrap(),
            "custom-dxmt-contents"
        );
        assert_eq!(fs::read_link(fw.join("Versions/Current")).unwrap(), Path::new("A"));
        assert_eq!(
            fs::read_link(fw.join("dxmt-native")).unwrap(),
            Path::new("Versions/Current/dxmt-native")
        );
    }

    fn sign_test_manifest(
        pair: &aws_lc_rs::signature::Ed25519KeyPair,
        release: &OverlayRelease,
    ) -> (Vec<u8>, Vec<u8>) {
        let manifest = OverlayManifest {
            format: MANIFEST_FORMAT,
            release: release.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let mut payload = Vec::with_capacity(MANIFEST_DOMAIN.len() + bytes.len());
        payload.extend_from_slice(MANIFEST_DOMAIN);
        payload.extend_from_slice(&bytes);
        let sig = pair.sign(&payload);
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());
        (bytes, format!("{sig_b64}\n").into_bytes())
    }

    fn release_for_tag(tag: &str) -> OverlayRelease {
        let mut rel = built_in();
        let old_base = format!("{OVERLAY_RELEASE_BASE}{}/", rel.tag);
        let new_base = format!("{OVERLAY_RELEASE_BASE}{tag}/");
        rel.tag = tag.into();
        let rewrite = |a: &mut OverlayAsset| {
            a.url = a.url.replace(&old_base, &new_base);
        };
        rewrite(&mut rel.wsd);
        for opt in [
            &mut rel.fexdarwin_run,
            &mut rel.virgl_render_server,
            &mut rel.libvirglrenderer,
            &mut rel.dxmt_native,
            &mut rel.neptune_windows,
            &mut rel.gst_rtsp_root,
            &mut rel.wine_media_clipboard,
            &mut rel.proton_experimental,
            &mut rel.proton_ge,
        ] {
            if let Some(a) = opt.as_mut() {
                rewrite(a);
            }
        }
        rel
    }

    #[test]
    fn signed_overlay_manifest_enforces_signature_origin_and_monotonic_version() {
        use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
        let base64 = base64::engine::general_purpose::STANDARD;
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let wrong_pair = Ed25519KeyPair::from_seed_unchecked(&[9u8; 32]).unwrap();
        let pub_b64 = base64.encode(pair.public_key().as_ref());

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Voile");
        fake_base_voile(&root, "v26.3.0-26");

        // Valid signed newer manifest is stored and selected by wanted_with_key.
        let newer = release_for_tag("v0.1.99-metalfx");
        let (manifest_bytes, sig_bytes) = sign_test_manifest(&pair, &newer);
        assert!(store_verified_manifest(&root, &manifest_bytes, &sig_bytes, &pub_b64));
        assert_eq!(wanted_with_key(&root, &pub_b64).tag, "v0.1.99-metalfx");

        // Tampering with the cached manifest on disk fails re-verification on read.
        let mut tampered = manifest_bytes.clone();
        tampered.push(b' ');
        fs::write(root.join(MANIFEST_FILE), &tampered).unwrap();
        assert_eq!(wanted_with_key(&root, &pub_b64).tag, built_in().tag);

        // Restore valid v0.1.99 cache, then verify remove_replaced preserves both files.
        assert!(store_verified_manifest(&root, &manifest_bytes, &sig_bytes, &pub_b64));
        crate::voile::remove_replaced(&root);
        assert!(root.join(MANIFEST_FILE).is_file());
        assert!(root.join(MANIFEST_SIG_FILE).is_file());

        // A valid signature from a different key is rejected.
        let (wrong_bytes, wrong_sig) = sign_test_manifest(&wrong_pair, &release_for_tag("v0.2.0-metalfx"));
        assert!(!store_verified_manifest(&root, &wrong_bytes, &wrong_sig, &pub_b64));
        assert_eq!(wanted_with_key(&root, &pub_b64).tag, "v0.1.99-metalfx");

        // A legitimately signed older tag cannot downgrade past v0.1.99 or built_in().
        let (older_bytes, older_sig) = sign_test_manifest(&pair, &release_for_tag("v0.1.50-metalfx"));
        assert!(!store_verified_manifest(&root, &older_bytes, &older_sig, &pub_b64));
        let (below_pin_bytes, below_pin_sig) =
            sign_test_manifest(&pair, &release_for_tag("v0.1.20-metalfx"));
        assert!(!store_verified_manifest(&root, &below_pin_bytes, &below_pin_sig, &pub_b64));

        // Even a signed manifest pointing at an external host or mismatched tag is rejected.
        let mut bad_url = release_for_tag("v0.2.1-metalfx");
        bad_url.wsd.url = "https://evil.example/wsd-arm64".into();
        let (bad_bytes, bad_sig) = sign_test_manifest(&pair, &bad_url);
        assert!(!store_verified_manifest(&root, &bad_bytes, &bad_sig, &pub_b64));
    }
}
