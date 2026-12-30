//! A build publishes an immutable Shelter record. Deployment metadata and
//! optional public provenance belong to the service, outside that record.
use super::*;

#[derive(Deserialize)]
struct BuildOutput {
    tag: String,
    image_path: PathBuf,
    reference_value_file: Option<PathBuf>,
}

pub(super) fn build_image(cli: &Cli, spec: &AgentSpec, prepared: &PreparedConfig) -> Result<()> {
    let command = builder::build_command(cli, prepared)?
        .args([
            "--work-dir".into(),
            prepared.shelter_work_dir.as_os_str().to_owned(),
            "build".into(),
            "--progress".into(),
            "rawjson".into(),
            "-q".into(),
            "--tag".into(),
            prepared.shelter_build_id.clone().into(),
            prepared.rendered_config.as_os_str().to_owned(),
        ])
        .stderr(Stdio::inherit())
        .output()
        .context("run Shelter build")?;
    anyhow::ensure!(
        command.status.success(),
        "Shelter build failed: {}",
        command.status
    );
    let output: BuildOutput =
        serde_json::from_slice(&command.stdout).context("read Shelter build result")?;
    let artifact = BuildArtifact::capture(&output.image_path)?;
    let reference = output
        .reference_value_file
        .context("build produced no reference values")?;
    let values: serde_json::Value = serde_json::from_slice(&fs::read(&reference)?)?;
    let root = prepared.build_result.parent().unwrap();
    fs::create_dir_all(root)?;
    let mut rekor = None;
    if spec.attestation.reference_values == ReferenceValueMode::Rekor {
        let config = spec
            .attestation
            .rekor
            .as_ref()
            .context("missing rekor configuration")?;
        match publish_reference(cli, config, root, &output.tag, &reference, &values) {
            Ok(meta) => rekor = Some(meta),
            Err(e) if !config.required => {
                eprintln!("[ca] optional Rekor publication failed: {e:#}")
            }
            Err(e) => return Err(e),
        }
    }
    write_json_atomic(
        &prepared.build_result,
        &serde_json::json!({
            "tag":output.tag,"image_path":output.image_path,"artifact":artifact,"reference_value":values,"rekor_value":rekor
        }),
    )
}

pub(super) fn publish_reference(
    cli: &Cli,
    config: &confidential_agent_core::spec::RekorSpec,
    root: &Path,
    tag: &str,
    reference: &Path,
    values: &serde_json::Value,
) -> Result<serde_json::Value> {
    let key = config
        .cosign_key
        .as_ref()
        .context("rekor.cosign_key is required to sign reference values")?;
    let id = config.artifact_id.as_deref().unwrap_or(tag);
    let id = if id.ends_with("-disk") {
        id.to_string()
    } else {
        format!("{id}-disk")
    };
    let version = match &config.artifact_version {
        Some(v) => v.clone(),
        None => format!("sha256:{}", sha256_file(reference)?),
    };
    let bank = config
        .rv_name
        .as_deref()
        .unwrap_or("measurement.uki.SHA-384");
    let input = if config.artifact_type == "uki" {
        let value = values
            .get(bank)
            .with_context(|| format!("missing UKI reference bank {bank}"))?;
        let path = root.join("rekor-input.json");
        write_json_atomic(&path, &serde_json::json!({(bank):value}))?;
        path
    } else {
        reference.to_owned()
    };
    let status = Command::new(&config.slsa_generator)
        .current_dir(root)
        .env("PATH", native_tools_path(&cli.tools_dir)?)
        .env(
            "COSIGN_PASSWORD",
            std::env::var_os("COSIGN_PASSWORD").unwrap_or_default(),
        )
        .arg("--artifact-type")
        .arg(&config.artifact_type)
        .arg("--artifact")
        .arg(input)
        .arg("--artifact-id")
        .arg(&id)
        .arg("--artifact-version")
        .arg(&version)
        .arg("--sign-key")
        .arg(key)
        .arg("--rekor-url")
        .arg(&config.rekor_url)
        .stdin(Stdio::null())
        .status()
        .context("publish reference values using slsa-generator")?;
    anyhow::ensure!(status.success(), "slsa-generator failed: {status}");
    Ok(
        serde_json::json!({"artifact_id":id,"artifact_version":version,"artifact_type":config.artifact_type,
        "rekor_url":config.rekor_url,"rv_name":bank}),
    )
}
