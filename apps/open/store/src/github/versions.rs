//! Pinned release selection, verification and installation provenance.
use super::*;
use std::io::Write;

pub(super) const VERSION_LIMIT: usize = 8;
const POLICY_ASSET: &str = "violet-install.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyAsset {
    url: String,
    digest: String,
    size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub repo: String,
    pub tag: String,
    pub commit: String,
    pub asset: ReleaseAsset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub repo: String,
    pub version: String,
    pub commit: Option<String>,
    pub digest: String,
    pub bytes: u64,
    /// The downloaded artifact matches its published digest.
    pub verified: bool,
    pub fresh_only: bool,
}

pub(super) fn is_commit(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn asset_digest(value: Option<&json::Val>) -> Result<Option<String>, String> {
    match value {
        None | Some(json::Val::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(|v| v.strip_prefix("sha256:"))
            .filter(|v| valid_sha256(v))
            .map(|v| Some(v.to_string()))
            .ok_or_else(|| "Invalid published SHA-256".into()),
    }
}

pub(super) fn safe_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.chars().any(|c| c.is_control() || c.is_whitespace())
        && tag
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn escaped_ref(name: &str) -> String {
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    encoded
}

fn github_json(url: &str) -> Result<json::Val, String> {
    let resp = http_get_follow(
        url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "VioletOS"),
        ],
    )?;
    if resp.status != 200 {
        return Err(format!("GitHub returned HTTP {}", resp.status));
    }
    json::parse(&resp.body).map_err(|_| "Malformed GitHub response".into())
}

/// Look up the actual ref, and peel an annotated tag to its commit. The release
/// API's target_commitish can be just a mutable branch and is not sufficient.
pub(super) fn resolve_ref(repo: &str, namespace: &str, name: &str) -> Result<String, String> {
    if !safe_tag(name) || !matches!(namespace, "heads" | "tags") {
        return Err("Invalid source ref".into());
    }
    let url = format!(
        "https://api.github.com/repos/{repo}/git/ref/{namespace}/{}",
        escaped_ref(name)
    );
    let mut response = github_json(&url)?;
    for _ in 0..5 {
        let object = response
            .get("object")
            .ok_or("Source ref is missing its object")?;
        let sha = object
            .get("sha")
            .and_then(json::Val::as_str)
            .filter(|v| is_commit(v))
            .ok_or("Invalid source object")?
            .to_string();
        match object.get("type").and_then(json::Val::as_str) {
            Some("commit") => return Ok(sha),
            Some("tag") if namespace == "tags" => {
                response = github_json(&format!(
                    "https://api.github.com/repos/{repo}/git/tags/{sha}"
                ))?;
            }
            _ => return Err("Source ref is not a commit".into()),
        }
    }
    Err("Too many nested source tags".into())
}

pub(super) fn policy_asset(rel: &json::Val) -> Result<Option<PolicyAsset>, String> {
    let Some(assets) = rel.get("assets").and_then(json::Val::as_arr) else {
        return Ok(None);
    };
    let Some(asset) = assets
        .iter()
        .find(|asset| asset.get("name").and_then(json::Val::as_str) == Some(POLICY_ASSET))
    else {
        return Ok(None);
    };
    let url = asset
        .get("browser_download_url")
        .and_then(json::Val::as_str)
        .filter(|url| valid_download_url(url))
        .ok_or("Invalid install policy URL")?;
    let size = asset
        .get("size")
        .and_then(json::Val::as_u64)
        .filter(|n| *n > 0 && *n <= 4096)
        .ok_or("Invalid install policy size")?;
    let digest =
        asset_digest(asset.get("digest"))?.ok_or("Install policy needs a published digest")?;
    Ok(Some(PolicyAsset {
        url: url.into(),
        digest,
        size,
    }))
}

fn parse_policy(bytes: &[u8], pkg: &str, digest: &str) -> Result<bool, String> {
    let root = json::parse(bytes).map_err(|_| "Invalid install policy")?;
    if root.get("schema").and_then(json::Val::as_u64) != Some(1)
        || root.get("package").and_then(json::Val::as_str) != Some(pkg)
        || root.get("artifact_sha256").and_then(json::Val::as_str) != Some(digest)
    {
        return Err("Install policy does not match this artifact".into());
    }
    match root.get("update_policy").and_then(json::Val::as_str) {
        Some("fresh-install-only") => Ok(true),
        Some("replace") => Ok(false),
        _ => Err("Unsupported install policy".into()),
    }
}

pub(super) fn fresh_only(pkg: &str, asset: &ReleaseAsset) -> Result<bool, String> {
    let Some(policy) = &asset.policy else {
        return Ok(false);
    };
    let digest = asset
        .digest
        .as_deref()
        .ok_or("Install policy needs a verified artifact")?;
    let bytes = read_bounded(&policy.url, 4096)?.ok_or("Missing install policy")?;
    if bytes.len() as u64 != policy.size || sha256_hex(&bytes) != policy.digest {
        return Err("Install policy SHA-256 or size mismatch".into());
    }
    parse_policy(&bytes, pkg, digest)
}

pub(super) fn guard_update(existing: bool, prior: bool, selected: bool) -> Result<(), String> {
    if existing && (prior || selected) {
        Err(
            "This release supports fresh installs only; updating could lose access to app data"
                .into(),
        )
    } else {
        Ok(())
    }
}

fn candidates(data: &[u8], pkg_id: &str, arch: TargetArch) -> Result<Vec<ReleaseAsset>, String> {
    let json = json::parse(data).map_err(|_| "Malformed GitHub release list")?;
    let releases = json.as_arr().ok_or("Malformed GitHub release list")?;
    let mut out = Vec::new();
    let mut first_error = None;
    for release in releases.iter().take(VERSION_LIMIT) {
        if release.get("draft") == Some(&json::Val::Bool(true)) {
            continue;
        }
        if !release
            .get("tag_name")
            .and_then(json::Val::as_str)
            .is_some_and(safe_tag)
        {
            continue;
        }
        match pick_asset_in_release(release, pkg_id, arch) {
            Ok(Some(asset)) if asset.digest.is_some() => out.push(asset),
            Ok(_) => {},
            Err(error) => { first_error.get_or_insert(error); }
        }
    }
    if out.is_empty() {
        if let Some(error) = first_error { return Err(error); }
    }
    Ok(out)
}

fn pin_versions(
    repo: &str,
    assets: Vec<ReleaseAsset>,
    mut resolve: impl FnMut(&str) -> Result<String, String>,
) -> Result<Vec<Version>, String> {
    let mut pinned = Vec::new();
    let mut resolved: Vec<(String, Result<String, String>)> = Vec::new();
    let mut first_error = None;
    for asset in assets {
        let tag = asset.tag.clone().expect("candidate has a tag");
        let result = match resolved.iter().find(|(key, _)| key == &tag) {
            Some((_, result)) => result.clone(),
            None => {
                let result = resolve(&tag);
                resolved.push((tag.clone(), result.clone()));
                result
            }
        };
        match result {
            Ok(commit) => pinned.push(Version { repo: repo.into(), tag, commit, asset }),
            Err(error) => { first_error.get_or_insert(error); }
        }
    }
    if pinned.is_empty() {
        if let Some(error) = first_error {
            return Err(format!("Could not verify any release tags: {error}"));
        }
    }
    Ok(pinned)
}

pub fn fetch_versions(repo: &str, pkg_id: &str) -> Result<Vec<Version>, String> {
    let repo = normalize_repo(repo).ok_or("Invalid GitHub repository")?;
    let resp = http_get_follow(
        &format!("https://api.github.com/repos/{repo}/releases?per_page={VERSION_LIMIT}"),
        &[
            ("User-Agent", "VioletOS"),
            ("Accept", "application/vnd.github+json"),
        ],
    )?;
    if resp.status != 200 {
        return Err(format!("GitHub returned HTTP {}", resp.status));
    }
    pin_versions(&repo, candidates(&resp.body, pkg_id, TargetArch::current())?, |tag| {
        resolve_ref(&repo, "tags", tag)
    })
}

pub(super) fn verify_asset(asset: &ReleaseAsset, length: u64, digest: &str) -> Result<(), String> {
    if asset.size != length {
        return Err("Download size does not match published asset".into());
    }
    if asset
        .digest
        .as_ref()
        .is_some_and(|expected| expected != digest)
    {
        return Err("Release checksum mismatch".into());
    }
    Ok(())
}

/// Bounded download for the published install policy.
fn read_bounded(url: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let (status, length, stream) = violet::http::get_stream_follow(
        url,
        &[("User-Agent", "VioletOS")],
        &[("User-Agent", "VioletOS")],
        MAX_REDIRECTS,
    )
    .map_err(|e| format!("Network error: {e}"))?;
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(format!("Download returned HTTP {status}"));
    }
    if length.is_some_and(|n| n > limit as u64) {
        return Err("File exceeds size limit".into());
    }
    let mut bytes = Vec::new();
    stream
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Download interrupted: {e}"))?;
    if bytes.len() > limit || length.is_some_and(|n| n != bytes.len() as u64) {
        return Err("Invalid download length".into());
    }
    Ok(Some(bytes))
}

fn receipt_name(pkg: &str, prefix: char) -> Option<String> {
    if !matches!(prefix, 'p' | 'q' | 'r')
        || is_reserved_pkg(pkg)
        || pkg.is_empty()
        || pkg.len() > 12
        || !pkg.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    // Runtime permits a built-in app to write /data/OWNER and /data/OWNER.*.
    // Neither /data/p-* nor /data/r-* belongs to Store.
    Some(format!("store.{prefix}-{pkg}"))
}

fn receipt_path(pkg: &str, prefix: char) -> Option<PathBuf> {
    if cfg!(target_os = "macos") && std::env::var_os("VIOLET_FAKE_DATA").is_none() {
        return None;
    }
    Some(cache_path().with_file_name(receipt_name(pkg, prefix)?))
}

fn present_or_uncertain(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn encode_receipt(r: &Receipt) -> String {
    let mut out = String::from("{");
    for (index, (name, value)) in [
        ("repo", r.repo.as_str()),
        ("version", r.version.as_str()),
        ("commit", r.commit.as_deref().unwrap_or("")),
        ("sha256", r.digest.as_str()),
    ]
    .iter()
    .enumerate()
    {
        if index > 0 {
            out.push(',');
        }
        json::push_escaped(&mut out, name);
        out.push(':');
        json::push_escaped(&mut out, value);
    }
    out.push_str(&format!(
        ",\"bytes\":{},\"verified\":{},\"fresh_only\":{}}}",
        r.bytes, r.verified, r.fresh_only
    ));
    out
}

fn decode_receipt(bytes: &[u8]) -> Option<Receipt> {
    if bytes.len() > 1024 {
        return None;
    }
    let root = json::parse(bytes).ok()?;
    let field = |name| root.get(name)?.as_str();
    let repo = field("repo")?;
    let version = field("version")?;
    let digest = field("sha256")?;
    let commit = field("commit")?;
    let size = root.get("bytes")?.as_u64()?;
    if normalize_repo(repo)?.as_str() != repo
        || !safe_tag(version)
        || !valid_sha256(digest)
        || (!commit.is_empty() && !is_commit(commit))
        || size == 0
        || size > MAX_BUNDLE_BYTES as u64
    {
        return None;
    }
    Some(Receipt {
        repo: repo.into(),
        version: version.into(),
        digest: digest.into(),
        bytes: size,
        commit: (!commit.is_empty()).then(|| commit.to_string()),
        verified: root.get("verified") == Some(&json::Val::Bool(true)),
        fresh_only: root.get("fresh_only") == Some(&json::Val::Bool(true)),
    })
}

fn read_receipt(path: &Path) -> Option<Receipt> {
    decode_receipt(&fs::read(path).ok()?)
}

pub fn load_receipt(pkg: &str) -> Option<Receipt> {
    read_receipt(&receipt_path(pkg, 'p')?)
}

pub fn protected_update(pkg: &str) -> bool {
    receipt_path(pkg, 'r').is_some_and(|path| present_or_uncertain(&path))
        || load_receipt(pkg).is_some_and(|receipt| receipt.fresh_only)
}

/// A separate per-package guard survives a failed receipt write after installation.
/// Record it before the installer commits; it is cleared only after a successful
/// removal or a new unprotected install into a previously empty package slot.
pub(super) fn persist_update_guard(pkg: &str) -> Result<(), String> {
    if cfg!(target_os = "macos") && std::env::var_os("VIOLET_FAKE_DATA").is_none() {
        return Ok(());
    }
    let path = receipt_path(pkg, 'r').ok_or("Invalid update protection package")?;
    write_synced(&path, b"fresh-install-only\n")
        .map_err(|e| format!("Could not record update protection: {e}"))
}

/// Mark a possibly mutating install before calling Runtime. A crash after the
/// package commit cannot expose the previous receipt as the new release.
pub(super) fn begin_receipt(pkg: &str) -> Result<(), String> {
    if cfg!(target_os = "macos") && std::env::var_os("VIOLET_FAKE_DATA").is_none() {
        return Ok(());
    }
    let path = receipt_path(pkg, 'p').ok_or("Invalid install receipt package")?;
    write_synced(&path, b"install pending\n")
        .map_err(|e| format!("Could not record pending install: {e}"))
}

pub(super) fn clear_update_guard(pkg: &str) {
    if let Some(path) = receipt_path(pkg, 'r') {
        let _ = fs::remove_file(path);
    }
}

pub(super) fn remove_receipt(pkg: &str) {
    for prefix in ['p', 'q'] {
        if let Some(path) = receipt_path(pkg, prefix) {
            let _ = fs::remove_file(path);
        }
    }
    clear_update_guard(pkg);
}

fn commit_receipt(path: &Path, pending: &Path, receipt: &Receipt) -> bool {
    if write_synced(pending, encode_receipt(receipt).as_bytes())
        .and_then(|_| fs::rename(pending, path))
        .and_then(|_| fs::File::open(path)?.sync_all())
        .is_ok() && read_receipt(path).as_ref() == Some(receipt)
    {
        return true;
    }
    // The package is installed, but its source receipt could not be confirmed.
    // The durable marker replaced the previous receipt before mutation.
    // The target file now contains either the marker or the new receipt,
    // even if power is lost before the scratch-file deletion is durable.
    let _ = write_synced(path, b"receipt unavailable\n");
    let _ = fs::remove_file(pending);
    false
}

pub(super) fn save_receipt(pkg: &str, receipt: &Receipt) -> bool {
    let (Some(path), Some(pending)) = (receipt_path(pkg, 'p'), receipt_path(pkg, 'q')) else {
        return false;
    };
    commit_receipt(&path, &pending, receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsable_versions_require_published_digest_and_valid_tag() {
        let digest = "a".repeat(64);
        let release = format!(
            r#"[{{"tag_name":"v1","assets":[{{"name":"checklist-aarch64.elf","browser_download_url":"https://example.com/a.elf","size":200,"digest":"sha256:{digest}"}}]}},{{"tag_name":"v0","assets":[{{"name":"checklist.elf","browser_download_url":"https://example.com/a.elf","size":100}}]}}]"#
        );
        let found = candidates(release.as_bytes(), "checklist", TargetArch::Aarch64).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag.as_deref(), Some("v1"));
        assert!(verify_asset(&found[0], 200, &digest).is_ok());
        assert!(verify_asset(&found[0], 201, &digest).is_err());
        assert!(verify_asset(&found[0], 200, &"b".repeat(64)).is_err());
        assert_eq!(escaped_ref("release/1"), "release%2F1");
        assert!(!safe_tag("release/../branch"));
        assert!(json::parse(format!("{}0{}", "[".repeat(80), "]".repeat(80)).as_bytes()).is_err());
        let policy = format!(
            r#"{{"schema":1,"package":"checklist","update_policy":"fresh-install-only","artifact_sha256":"{digest}"}}"#
        );
        assert_eq!(
            parse_policy(policy.as_bytes(), "checklist", &digest),
            Ok(true)
        );
        assert!(parse_policy(policy.as_bytes(), "another", &digest).is_err());
        assert!(guard_update(true, false, true).is_err());
        assert!(guard_update(true, true, false).is_err());
        assert!(guard_update(false, true, true).is_ok());
    }

    #[test]
    fn browsing_skips_bad_metadata_and_individual_unresolved_tags() {
        let digest = "a".repeat(64);
        let releases = format!(r#"[
            {{"tag_name":"bad-digest","assets":[{{"name":"app.elf","browser_download_url":"https://example.com/bad.elf","size":20,"digest":"not-a-digest"}}]}},
            {{"tag_name":"unresolved","assets":[{{"name":"app.elf","browser_download_url":"https://example.com/missing.elf","size":20,"digest":"sha256:{digest}"}}]}},
            {{"tag_name":"good","assets":[{{"name":"app.elf","browser_download_url":"https://example.com/good.elf","size":20,"digest":"sha256:{digest}"}}]}}
        ]"#);
        let assets = candidates(releases.as_bytes(), "app", TargetArch::Aarch64).unwrap();
        assert_eq!(assets.len(), 2);
        let versions = pin_versions("owner/app", assets.clone(), |tag| {
            if tag == "good" { Ok("b".repeat(40)) } else { Err("GitHub returned HTTP 503".into()) }
        }).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].tag, "good");
        assert!(pin_versions("owner/app", assets, |_| Err("GitHub returned HTTP 503".into()))
            .unwrap_err().contains("Could not verify any release tags"));
    }

    #[test]
    fn automatic_release_selection_reports_policy_failures_without_falling_back() {
        let digest = "a".repeat(64);
        let releases = format!(r#"[
            {{"tag_name":"v4","assets":[{{"name":"app-aarch64.vbdl","browser_download_url":"https://example.com/v4.vbdl","size":20,"digest":"sha256:{digest}"}},{{"name":"violet-install.json","browser_download_url":"https://example.com/v4.json","size":20,"digest":"sha256:{digest}"}}]}},
            {{"tag_name":"v3","assets":[{{"name":"app-aarch64.vbdl","browser_download_url":"https://example.com/v3.vbdl","size":20,"digest":"sha256:{digest}"}}]}},
            {{"tag_name":"v2","assets":[{{"name":"app-aarch64.vbdl","browser_download_url":"https://example.com/v2.vbdl","size":20,"digest":"sha256:{digest}"}}]}}
        ]"#);
        let prepare = |asset: &ReleaseAsset| {
            if asset.policy.is_some() {
                parse_policy(b"{ malformed", "app", &digest)
            } else { Ok(false) }
        };
        let choose = |updating, installed| select_release_asset(
            releases.as_bytes(), "app", TargetArch::Aarch64, updating, installed, prepare,
        );
        assert!(choose(false, None).unwrap_err().contains("Retry Install"));
        assert!(choose(true, Some("v2")).unwrap_err().contains("Retry Update"));
        // A transient outage must stop selection at the first candidate too.
        let mut attempted = Vec::new();
        let error = select_release_asset(releases.as_bytes(), "app", TargetArch::Aarch64,
            true, Some("v2"), |asset| { attempted.push(asset.tag.clone()); Err::<(), _>("HTTP 503".into()) }).unwrap_err();
        assert!(error.contains("HTTP 503") && error.contains("installed version kept"));
        assert_eq!(attempted, vec![Some("v4".into())]);
        assert!(choose(true, Some("v3")).unwrap_err().contains("installed version kept"));
        assert!(choose(true, Some("unknown")).is_err());
        assert!(choose(true, None).is_err());

        let bad_policy_digest = releases.replace(
            &format!(r#""browser_download_url":"https://example.com/v4.json","size":20,"digest":"sha256:{digest}""#),
            r#""browser_download_url":"https://example.com/v4.json","size":20,"digest":"sha256:invalid""#,
        );
        assert!(select_release_asset(bad_policy_digest.as_bytes(), "app", TargetArch::Aarch64,
            false, None, |_| Ok(())).unwrap_err().contains("Could not verify release"));

        // The valid fresh-only policy is an authorization denial, never a
        // malformed-candidate reason to select the previous replacement.
        let (selected, fresh_only) = select_release_asset(
            releases.as_bytes(), "app", TargetArch::Aarch64, true, Some("v2"), |_| Ok(true),
        ).unwrap().unwrap();
        assert_eq!(selected.tag.as_deref(), Some("v4"));
        assert!(guard_update(true, false, fresh_only).is_err());
    }

    #[test]
    fn receipts_and_guards_are_owned_and_pending_hides_stale_provenance() {
        for prefix in ['p', 'q', 'r'] {
            assert_eq!(receipt_name("checklist", prefix).unwrap(), format!("store.{prefix}-checklist"));
            assert_eq!(receipt_name("abcdefghijkl", prefix).unwrap().len(), 20);
            assert!(receipt_name("abcdefghijklm", prefix).is_none());
            assert!(receipt_name("../other", prefix).is_none());
            assert!(receipt_name("store", prefix).is_none());
        }
        assert!(receipt_name("checklist", '/').is_none());
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("store-receipt-{}-{unique}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join(receipt_name("checklist", 'p').unwrap());
        let pending = root.join(receipt_name("checklist", 'q').unwrap());
        let guard = root.join(receipt_name("checklist", 'r').unwrap());
        let mut receipt = Receipt {
            repo: "example/checklist".into(), version: "v1".into(), commit: Some("a".repeat(40)),
            digest: "b".repeat(64), bytes: 50, verified: true, fresh_only: true,
        };
        write_synced(&path, encode_receipt(&receipt).as_bytes()).unwrap();
        assert_eq!(read_receipt(&path), Some(receipt.clone()));
        write_synced(&guard, b"fresh-install-only\n").unwrap();
        write_synced(&path, b"install pending\n").unwrap();
        assert!(read_receipt(&path).is_none());
        assert!(present_or_uncertain(&guard));
        receipt.version = "v2".into();
        // Force a failed scratch write after the durable marker. It must never reveal the old receipt.
        fs::create_dir(&pending).unwrap();
        assert!(!commit_receipt(&path, &pending, &receipt));
        assert!(read_receipt(&path).is_none());
        assert!(present_or_uncertain(&guard));
        assert!(write_synced(&pending, b"fresh-install-only\n").is_err());
        fs::remove_dir(&pending).unwrap();
        assert!(commit_receipt(&path, &pending, &receipt));
        assert_eq!(read_receipt(&path), Some(receipt));
        assert!(present_or_uncertain(&guard));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn receipt_round_trip_and_tamper_rejection() {
        let receipt = Receipt {
            repo: "example/checklist".into(),
            version: "v0.2".into(),
            commit: Some("a".repeat(40)),
            digest: "b".repeat(64),
            bytes: 50,
            verified: true,
            fresh_only: true,
        };
        let encoded = encode_receipt(&receipt);
        assert_eq!(decode_receipt(encoded.as_bytes()), Some(receipt));
        assert!(decode_receipt(encoded.replace(&"b".repeat(64), "bad").as_bytes()).is_none());
        assert!(decode_receipt(b"{}").is_none());
    }
}
