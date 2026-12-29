//! Portable Shelter artifacts and their account-local ECS publications.
use super::*;

#[derive(Deserialize)]
struct ReleaseIdentity {
    manifest_digest: String,
    artifact_alias: String,
    disk_digest: String,
    disk_size: u64,
    runtime_metadata: RuntimeIdentity,
}

#[derive(Deserialize)]
struct RuntimeIdentity {
    image_variant: String,
}

#[derive(Deserialize)]
struct ArtifactManifest {
    pub(super) manifest_digest: String,
    outputs: Vec<ArtifactOutput>,
}

// Keep the build identity in the service's private result, outside Shelter's
// artifact directory. Future uploads verify the bytes against this receipt.
#[cfg(any(feature = "full", test))]
impl BuildArtifact {
    pub(in crate::app) fn capture(image: &Path) -> Result<Self> {
        let bytes = fs::read(image.with_file_name("artifact-manifest.json"))?;
        let manifest: ArtifactManifest = serde_json::from_slice(&bytes)?;
        let disk = manifest.disk()?;
        Ok(Self {
            manifest_sha256: format!("sha256:{:x}", Sha256::digest(&bytes)),
            source_sha256: disk
                .digest
                .strip_prefix("sha256:")
                .context("expected SHA-256 disk digest")?
                .to_owned(),
            source_size: disk.size,
            manifest_digest: manifest.manifest_digest,
        })
    }

    pub(super) fn verified_disk(&self, path: PathBuf) -> Result<PathBuf> {
        anyhow::ensure!(
            path.metadata()?.len() == self.source_size && sha256_file(&path)? == self.source_sha256,
            "local image does not match the built disk"
        );
        Ok(path)
    }
}

#[test]
fn rewriting_the_disk_and_manifest_cannot_change_the_build_receipt() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let disk = dir.path().join("image.qcow2");
    let write = |contents: &[u8]| -> Result<()> {
        fs::write(&disk, contents)?;
        write_json_atomic(
            &dir.path().join("artifact-manifest.json"),
            &serde_json::json!({
                "manifest_digest": "sha256:original",
                "outputs": [{"role":"disk", "path":"image.qcow2", "size":contents.len(),
                            "digest":format!("sha256:{}",sha256_file(&disk)?)}]
            }),
        )
    };
    write(b"original")?;
    let receipt = BuildArtifact::capture(&disk)?;
    receipt.verified_disk(disk.clone())?;
    write(b"modified")?;
    assert!(receipt.verified_disk(disk).is_err());
    Ok(())
}

impl ArtifactManifest {
    fn disk(&self) -> Result<&ArtifactOutput> {
        self.outputs
            .iter()
            .find(|output| output.role == "disk")
            .context("artifact has no disk")
    }
}

#[derive(Deserialize)]
struct ArtifactOutput {
    role: String,
    digest: String,
    size: u64,
    path: PathBuf,
}

fn read_artifact_manifest(path: &Path) -> Result<ArtifactManifest> {
    serde_json::from_reader(File::open(path).with_context(|| format!("open {}", path.display()))?)
        .context("read Shelter artifact manifest")
}

fn shelter_json<T: serde::de::DeserializeOwned>(cli: &Cli, args: &[OsString]) -> Result<T> {
    command_json(shelter_command(cli, args)?)
}

fn command_json<T: serde::de::DeserializeOwned>(mut command: Command) -> Result<T> {
    let output = command.output().context("run Shelter")?;
    anyhow::ensure!(
        output.status.success(),
        "Shelter {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn release_identity(cli: &Cli, path: &Path, release_digest: &str) -> Result<ReleaseIdentity> {
    shelter_json(
        cli,
        &[
            "cloud".into(),
            "image".into(),
            "inspect-release".into(),
            path.into(),
            "--metadata-only".into(),
            "--release-digest".into(),
            release_digest.into(),
        ],
    )
}

pub(in crate::app) struct Location {
    pub(super) account: String,
    path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Publication {
    Builder { service: String, key: String },
    Imported(PublishedImage),
}

fn directory(state: &Path, manifest: &str) -> Result<PathBuf> {
    let digest = manifest
        .strip_prefix("sha256:")
        .context("expected a Shelter manifest digest")?;
    anyhow::ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Shelter manifest digest"
    );
    Ok(absolute_path_for_state(state)
        .join("image-publications")
        .join(digest))
}

#[cfg(any(feature = "full", test))]
pub(super) fn has_publication(state: &Path, digest: &str) -> Result<bool> {
    Ok(directory(state, digest)?.is_dir())
}

impl Location {
    pub(super) fn new(cli: &Cli, region: &str, manifest: &str) -> Result<Self> {
        Self::for_account(
            &cli.state_dir,
            caller_account(cli, region)?,
            region,
            manifest,
        )
    }

    pub(super) fn for_account(
        state_dir: &Path,
        account: String,
        region: &str,
        manifest: &str,
    ) -> Result<Self> {
        let dir = directory(state_dir, manifest)?;
        validate_service_id(region)?;
        Ok(Self {
            path: dir.join(&account).join(format!("{region}.json")),
            account,
        })
    }

    pub(super) fn lock(&self) -> Result<StateDirLock> {
        lock_operation_file(&self.path.with_extension("lock"))
    }

    pub(super) fn read(&self) -> Result<Option<Publication>> {
        match File::open(&self.path) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub(super) fn save_imported(&self, entry: PublishedImage) -> Result<()> {
        write_json_atomic(&self.path, &Publication::Imported(entry))
    }

    pub(super) fn remove_builder(&self, service: &str, key: &str) -> Result<()> {
        let _lock = self.lock()?;
        if matches!(self.read()?, Some(Publication::Builder {service: owner, key: ref_key}) if owner == service && ref_key == key)
        {
            fs::remove_file(&self.path)?;
        }
        Ok(())
    }

    #[cfg(any(feature = "full", test))]
    pub(super) fn record_builder(&self, service: &str, key: &str) -> Result<()> {
        write_json_atomic(
            &self.path,
            &Publication::Builder {
                service: service.into(),
                key: key.into(),
            },
        )
    }

    pub(super) fn entry(&self, cli: &Cli) -> Result<Option<PublishedImage>> {
        match self.read()? {
            Some(Publication::Imported(image)) => Ok(Some(image)),
            Some(Publication::Builder { service, key }) => Ok(read_service_state_file(
                &context_paths(&cli.state_dir, &service).service_state,
            )?
            .and_then(|mut state| state.build.published.remove(&key))),
            None => Ok(None),
        }
    }
}

pub(in crate::app) fn published_override(
    cli: &Cli,
    source: &confidential_agent_core::spec::PublishedImageSpec,
    region: &str,
) -> Result<Option<String>> {
    if !cli.state_dir.join("image-publications").is_dir() {
        return Ok(None);
    }
    let release = release_identity(cli, &source.release, &source.release_digest)?;
    Ok(publication_for_release(cli, &release, region)?.and_then(available_image_id))
}

fn publication_for_release(
    cli: &Cli,
    release: &ReleaseIdentity,
    region: &str,
) -> Result<Option<PublishedImage>> {
    if !directory(&cli.state_dir, &release.manifest_digest)?.is_dir() {
        return Ok(None);
    }
    let location = Location::new(cli, region, &release.manifest_digest)?;
    let Some(entry) = location.entry(cli)? else {
        return Ok(None);
    };
    if entry.account_id != location.account {
        return Ok(None);
    }
    let sha = release
        .disk_digest
        .strip_prefix("sha256:")
        .context("expected a SHA-256 disk digest")?;
    check_disk_binding(
        &entry,
        &release.runtime_metadata.image_variant,
        sha,
        release.disk_size,
    )?;
    Ok(Some(entry))
}

fn available_image_id(entry: PublishedImage) -> Option<String> {
    if entry.retiring || entry.status != STATUS_AVAILABLE {
        return None;
    }
    entry.image_id
}

pub(in crate::app) fn resolve_artifact(
    cli: &Cli,
    image_release: &Path,
    release_digest: &str,
    region: &str,
) -> Result<Option<String>> {
    let release = release_identity(cli, image_release, release_digest)?;
    if let Some(entry) = publication_for_release(cli, &release, region)? {
        let Some(id) = available_image_id(entry) else {
            return Ok(None);
        };
        return Ok(
            (describe_image_status(cli, region, &id)?.as_deref() == Some("Available"))
                .then_some(id),
        );
    }
    let sha = release
        .disk_digest
        .strip_prefix("sha256:")
        .context("expected a SHA-256 disk digest")?;
    find_existing_published_image(
        cli,
        region,
        "artifact",
        &release.runtime_metadata.image_variant,
        &release.artifact_alias,
        sha,
    )
}

fn verify_disk(
    cli: &Cli,
    base: &Path,
    release: &ReleaseIdentity,
    source: &Path,
    digest: &str,
    deep: bool,
) -> Result<PathBuf> {
    let file = if base.is_dir() {
        base.join("artifact-manifest.json")
    } else {
        base.to_owned()
    };
    let manifest = read_artifact_manifest(&file)?;
    #[derive(Deserialize)]
    struct Verification {
        manifest_digest: String,
    }
    let checked: Verification = if deep {
        eprintln!("[ca] Verifying release integrity and inspecting the local disk structure");
        command_json(builder::verify_command(cli, &file)?)?
    } else {
        eprintln!("[ca] Verifying prebuilt image files against the trusted release manifest");
        shelter_json(
            cli,
            &[
                "cloud".into(),
                "image".into(),
                "verify".into(),
                file.as_os_str().into(),
                "--release".into(),
                source.into(),
                "--release-digest".into(),
                digest.into(),
            ],
        )?
    };
    anyhow::ensure!(
        checked.manifest_digest == release.manifest_digest,
        "artifact does not match the release manifest"
    );
    let disk = manifest.disk()?;
    anyhow::ensure!(
        manifest.manifest_digest == release.manifest_digest
            && disk.digest == release.disk_digest
            && disk.size == release.disk_size,
        "artifact disk does not match release"
    );
    let path = file
        .parent()
        .context("manifest path has no parent")?
        .join(&disk.path);
    Ok(path)
}

pub(super) fn publish_artifact(
    cli: &Cli,
    args: &ImagePublishArgs,
    input: &Path,
) -> Result<PublishedImage> {
    anyhow::ensure!(
        !args.verify_disk || cfg!(target_os = "linux"),
        "--verify-disk requires Linux disk tools"
    );
    let source = args
        .image_release
        .as_deref()
        .context("expected --image-release")?;
    let digest = args
        .release_digest
        .as_deref()
        .context("expected --release-digest")?;
    let release = release_identity(cli, source, digest)?;
    let disk_path = verify_disk(cli, input, &release, source, digest, args.verify_disk)?;
    let region = args.region.as_deref().context("expected --region")?;
    let location = Location::new(cli, region, &release.manifest_digest)?;
    let mut lock = location.lock()?;
    let disk = || Ok(disk_path);
    let sha = release
        .disk_digest
        .strip_prefix("sha256:")
        .context("expected a SHA-256 disk digest")?;
    let source = DiskPublication {
        account: &location.account,
        manifest_digest: &release.manifest_digest,
        region,
        service_id: "artifact",
        variant: &release.runtime_metadata.image_variant,
        build_id: &release.artifact_alias,
        source_sha256: sha,
        source_size: release.disk_size,
    };
    if let Some(Publication::Builder { service, key }) = location.read()? {
        // Service operations always acquire the service lock first.
        drop(lock);
        let _service = lock_service_operation(&cli.state_dir, &service)?;
        lock = location.lock()?;
        anyhow::ensure!(
            matches!(location.read()?, Some(Publication::Builder {service: owner, key: owned_key}) if owner == service && owned_key == key),
            "builder publication changed while waiting; retry image publish"
        );
        if let Some((mut state, entry)) =
            read_service_state_file(&context_paths(&cli.state_dir, &service).service_state)?
                .and_then(|state| {
                    state
                        .build
                        .published
                        .get(&key)
                        .cloned()
                        .map(|entry| (state, entry))
                })
        {
            check_disk_binding(
                &entry,
                &release.runtime_metadata.image_variant,
                sha,
                release.disk_size,
            )?;
            return publish_disk(
                cli,
                &RealPublishCloudOps,
                DiskPublication {
                    service_id: &service,
                    ..source
                },
                Some(entry),
                disk,
                !args.no_wait,
                |entry| persist_published(cli, &mut state, &key, entry),
            );
        }
    }
    let _lock = lock;
    let prior = location.entry(cli)?;
    if let Some(entry) = &prior {
        check_disk_binding(
            entry,
            &release.runtime_metadata.image_variant,
            sha,
            release.disk_size,
        )?;
    }
    publish_disk(
        cli,
        &RealPublishCloudOps,
        source,
        prior,
        disk,
        !args.no_wait,
        |entry| location.save_imported(entry),
    )
}

pub(super) fn check_disk_binding(
    entry: &PublishedImage,
    variant: &str,
    sha: &str,
    size: u64,
) -> Result<()> {
    anyhow::ensure!(
        entry.variant == variant && entry.source_sha256 == sha && entry.source_size == size,
        "publication does not match the requested artifact disk and variant"
    );
    Ok(())
}

pub(super) fn unpublish_artifact(
    cli: &Cli,
    ops: &impl PublishCloudOps,
    args: &ImageUnpublishArgs,
) -> Result<()> {
    let region = args
        .region
        .as_deref()
        .context("choose --region for the artifact publication")?;
    let location = Location::new(cli, region, &args.service)?;
    let _lock = location.lock()?;
    let entry = match location.read()? {
        Some(Publication::Imported(entry)) => entry,
        Some(Publication::Builder { service, .. }) => {
            bail!("use image unpublish {service} --region {region} for this builder")
        }
        None => bail!("no publication for this artifact and region in the current account"),
    };
    anyhow::ensure!(
        args.variant
            .as_ref()
            .map_or(true, |variant| variant == &entry.variant)
            && args
                .image_id
                .as_deref()
                .map_or(true, |id| entry.image_id.as_deref() == Some(id)),
        "no publication matches the requested image ID and variant"
    );
    anyhow::ensure!(
        !entry.exported || args.force,
        "published image is retained by an exported release; use --force to retire it"
    );
    let _lease = entry
        .image_id
        .as_deref()
        .map(|id| lock_image_operation(&cli.state_dir, region, id, false))
        .transpose()?;
    if let Some(id) = &entry.image_id {
        if !args.force {
            let refs = image_references(&cli.state_dir, id)?;
            anyhow::ensure!(
                refs.is_empty(),
                "published image {id} is retained: {}",
                refs.join("; ")
            );
        }
    }
    retire_entry(cli, ops, entry, args.force, |entry| {
        location.save_imported(entry)
    })?;
    fs::remove_file(location.path)?;
    Ok(())
}

pub(in crate::app) fn imported_image_entries(state_dir: &Path) -> Result<Vec<ImageListEntry>> {
    let root = state_dir.join("image-publications");
    let mut rows = Vec::new();
    if !root.exists() {
        return Ok(rows);
    }
    for manifest in fs::read_dir(root)? {
        let manifest = manifest?;
        if !manifest.file_type()?.is_dir() {
            continue;
        }
        let digest = format!("sha256:{}", manifest.file_name().to_string_lossy());
        for account in fs::read_dir(manifest.path())? {
            let account = account?;
            if !account.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(account.path())? {
                let path = file?.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(Publication::Imported(entry)) = (Location {
                    path: path.clone(),
                    account: account.file_name().to_string_lossy().into_owned(),
                })
                .read()?
                else {
                    continue;
                };
                let shown = format!(
                    "{}/{}:{}({})",
                    entry.account_id,
                    entry.region,
                    entry.image_id.as_deref().unwrap_or("-"),
                    entry.status
                );
                rows.push(ImageListEntry {
                    service_id: digest.clone(),
                    build_id: entry.build_id.clone(),
                    phase: Some(if entry.retiring {
                        "retiring".into()
                    } else {
                        entry.status.clone()
                    }),
                    current: false,
                    image_present: false,
                    image_size: None,
                    image_path: PathBuf::new(),
                    build_result: path,
                    published: Some(shown),
                    publications: vec![entry],
                });
            }
        }
    }
    Ok(rows)
}
