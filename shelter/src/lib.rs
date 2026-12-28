use anyhow::Result;
use confidential_agent_core::peerings::{PeeringScope, PeeringsFile};
use confidential_agent_core::schema::{confidential_ports, AGENT_CARD_PORT, DAEMON_STATUS_PORT};
use confidential_agent_core::spec::{
    image_disk_bytes, AgentSpec, AttestationMode, AttestationTee, BuildContainerSpec, ContainerMode,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct GuestAssets {
    pub agentd_bin: PathBuf,
    pub agentd_service: PathBuf,
    pub gateway_bin: PathBuf,
    pub gateway_service: PathBuf,
    pub tng_service: PathBuf,
    pub fde_config_file: PathBuf,
    pub policy_default: PathBuf,
    pub policy_local_dev: PathBuf,
    pub guest_setup_script: Option<PathBuf>,
    pub extra_files: Vec<GuestFileAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestFileAsset {
    pub source: PathBuf,
    pub destination: String,
    pub executable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ShelterRenderOptions {
    pub deploy_resource_name: Option<String>,
    pub local_image_import_name: Option<String>,
    pub cloud_image_id: Option<String>,
    /// Runtime-only deployment data. This is never rendered into build-only
    /// configs and is intentionally independent from Shelter's Trustee mode.
    pub deploy_user_data: Option<String>,
    pub mesh_peer_cidrs: Vec<String>,
    pub peerings: PeeringsFile,
    /// The deploy host's egress IP/CIDR (e.g. "203.0.113.10/32"), detected
    /// by the one-click installer via `detect_public_ip()`. Passed to
    /// DeployConfig.deployer_cidr for ALB SG rule generation.
    pub deployer_cidr: Option<String>,
}

pub fn render_build_config(spec: &AgentSpec, assets: &GuestAssets) -> Result<String> {
    spec.ensure_mvp_supported()?;
    let build = &spec.build;
    let mut image = serde_json::json!({
        "rootfs":"disk", "init":"systemd", "kernel":{"modules_policy":"full"}
    });
    if let Some(size) = &build.resize {
        image["disk_size"] = image_disk_bytes(size)?.to_string().into();
    }
    if let Some(compression) = build.qcow2_compression {
        image["qcow2_compression"] = serde_json::to_value(compression)?;
    }
    let mut services = vec!["confidential-agentd.service", "cai-gateway.service"];
    if spec.deploys_debug_image() {
        services.push("sshd.service");
    }
    let scripts: Vec<_> = assets
        .guest_setup_script
        .iter()
        .chain(build.scripts.iter())
        .map(|path| serde_json::json!({"source":path, "stage":"post-install"}))
        .collect();
    let mut initrd = build.initrd.clone().unwrap_or_default();
    initrd.binaries.extend([
        PathBuf::from("/usr/local/bin/confidential-agentd"),
        PathBuf::from("/usr/bin/confidential-data-hub"),
    ]);
    let mut artifact = serde_json::json!({
        "distribution":{"id":"alinux","release":"3"},
        "image": image,
        "packages":{"runtime":shelter_packages(spec)},
        "repositories":build.repos,
        "files":guest_files(assets),
        "scripts":scripts,
        "services":{"enable":services},
        "capabilities":{"network":true},
        "security":ShelterSecurity::challenge_defaults(assets, spec),
        "initrd":initrd
    });
    artifact["initrd"]["network"] = true.into();
    if build.cleanup.remove_static_libs == Some(false) {
        artifact["cleanup"] = serde_json::json!({"keep":["static_libs"]});
    }
    if let Some(container) = &build.container {
        artifact["container"] = container_input(container)?;
    }
    Ok(serde_yaml::to_string(
        &serde_json::json!({"artifact":artifact}),
    )?)
}

fn container_input(container: &BuildContainerSpec) -> Result<serde_json::Value> {
    let mut input = serde_json::json!({
        "mode":container.mode, "command":container.command, "environment":container.env,
        "working_directory":container.working_dir,"image":container.image,
        "archive":container.archive,"name":container.name,"pull":container.pull,
    });
    if container.mode == ContainerMode::Runtime {
        input["runtime"] = serde_json::to_value(container.runtime)?;
        if let Some(network) = container.network {
            input["network"] = network.into();
        }
        if !container.mounts.is_empty() {
            input["mounts"] = serde_json::to_value(&container.mounts)?;
        }
    }
    Ok(input)
}

fn shelter_packages(spec: &AgentSpec) -> Vec<String> {
    let mut packages = spec.build.packages.clone();
    // A single-node image can later be published and consumed as an OHTTP
    // replica group. Its guest must already contain the membership firewall.
    // The Trustiflux startup unit uses ss to wait for the CDH listener.
    for required in ["iptables", "libtdx-verify", "iproute"] {
        if !packages.iter().any(|package| package == required) {
            packages.push(required.to_string());
        }
    }
    if (spec.deploys_debug_image() || spec.service.ssh)
        && !packages.iter().any(|package| package == "openssh-server")
    {
        packages.push("openssh-server".to_string());
    }
    packages
}

fn guest_files(assets: &GuestAssets) -> Vec<ShelterFileMapping> {
    let mut files = vec![
        ShelterFileMapping {
            source: assets.agentd_bin.clone(),
            destination: Some("/usr/local/bin/confidential-agentd".to_string()),
            executable: true,
        },
        ShelterFileMapping {
            source: assets.agentd_service.clone(),
            destination: Some("/etc/systemd/system/confidential-agentd.service".to_string()),
            executable: false,
        },
        ShelterFileMapping {
            source: assets.gateway_bin.clone(),
            destination: Some("/usr/local/bin/cai-gateway".to_string()),
            executable: true,
        },
        ShelterFileMapping {
            source: assets.gateway_service.clone(),
            destination: Some("/etc/systemd/system/cai-gateway.service".to_string()),
            executable: false,
        },
        ShelterFileMapping {
            source: assets.tng_service.clone(),
            destination: Some("/etc/systemd/system/trusted-network-gateway.service".to_string()),
            executable: false,
        },
        ShelterFileMapping {
            source: assets.policy_default.clone(),
            destination: Some(
                "/opt/confidential-agent/policies/trustee-opa-default.rego".to_string(),
            ),
            executable: false,
        },
        ShelterFileMapping {
            source: assets.policy_local_dev.clone(),
            destination: Some(
                "/opt/confidential-agent/policies/trustee-opa-local-dev.rego".to_string(),
            ),
            executable: false,
        },
    ];

    files.extend(assets.extra_files.iter().map(|asset| ShelterFileMapping {
        source: asset.source.clone(),
        destination: Some(asset.destination.clone()),
        executable: asset.executable,
    }));

    files
}

fn render_deploy_config(
    spec: &AgentSpec,
    options: &ShelterRenderOptions,
) -> Result<ShelterDeployConfig> {
    let deploy = &spec.deploy;
    let mut tags = BTreeMap::new();
    tags.insert(
        "confidential-agent-service".to_string(),
        spec.service.id.clone(),
    );
    tags.insert(
        "confidential-agent-image-variant".to_string(),
        spec.image_variant().to_string(),
    );

    Ok(ShelterDeployConfig {
        name: options
            .deploy_resource_name
            .clone()
            .unwrap_or_else(|| spec.service.id.clone()),
        region: deploy.region.clone(),
        zone_id: deploy.zone_id.clone(),
        ip: deploy.private_ip.clone(),
        instance_type: deploy.instance_type.clone(),
        disk_size: Some(spec.deployment_disk_gb()?),
        security_group: ShelterDeploySecurityGroup {
            rules: security_group_rules(spec, options),
        },
        image_id: options.cloud_image_id.clone(),
        image: options
            .cloud_image_id
            .is_none()
            .then(|| ShelterDeployImageConfig {
                name: options
                    .local_image_import_name
                    .clone()
                    .unwrap_or_else(|| shelter_build_id(spec)),
            }),
        vpc_id: deploy.vpc_id.clone(),
        vswitch_id: deploy.vswitch_id.clone(),
        security_group_id: deploy.security_group_id.clone(),
        user_data: options.deploy_user_data.clone(),
        tags,
        replicas: if spec.deploy.replicas > 1 {
            Some(spec.deploy.replicas)
        } else {
            None
        },
        slb: spec.deploy.slb.as_ref().map(|slb| ShelterSlbConfig {
            enabled: slb.enabled,
            slb_type: slb.slb_type,
            ports: spec.service.connect.iter().map(|p| p.port()).collect(),
            allowed_cidrs: connect_peer_cidrs(options),
        }),
        deployer_cidr: options.deployer_cidr.clone(),
    })
}

/// Render the cloud runtime document used with an immutable Shelter image.
///
/// The image operand determines the local disk; the runtime document contains
/// only deployment intent and never includes build-host paths or guest assets.
pub fn render_runtime_config(spec: &AgentSpec, options: &ShelterRenderOptions) -> Result<String> {
    spec.ensure_mvp_supported()?;
    render_runtime_document(spec.attestation.tee, render_deploy_config(spec, options)?)
}

fn render_runtime_document(tee: AttestationTee, deploy: ShelterDeployConfig) -> Result<String> {
    // CA verifies the evidence and releases secrets independently of Shelter.
    serde_yaml::to_string(&ShelterRuntimeDocument {
        default_target: "deploy",
        targets: BTreeMap::from([(
            "deploy",
            ShelterRuntimeDocumentTarget {
                provider: "terraform-alicloud",
                tee: shelter_cc(tee),
                attestation: "disabled",
                provider_options: deploy,
            },
        )]),
    })
    .map_err(Into::into)
}

/// Compile deployment intent for a signed image release using the same V2
/// runtime document as locally built images.
pub fn render_image_runtime_target(
    spec: &AgentSpec,
    options: &ShelterRenderOptions,
    image_id: Option<&str>,
) -> Result<String> {
    let options = ShelterRenderOptions {
        cloud_image_id: image_id
            .map(str::to_string)
            .or_else(|| options.cloud_image_id.clone()),
        ..options.clone()
    };
    spec.ensure_mvp_supported()?;
    let mut deploy = render_deploy_config(spec, &options)?;
    // The signed release supplies its image identity. A manifest digest must
    // not be converted into a cloud image import name.
    deploy.image = None;
    render_runtime_document(spec.attestation.tee, deploy)
}

pub fn shelter_build_id(spec: &AgentSpec) -> String {
    format!("{}-{}", spec.image_id(), spec.image_variant())
}

fn security_group_rules(
    spec: &AgentSpec,
    options: &ShelterRenderOptions,
) -> Vec<ShelterDeploySecurityGroupRule> {
    let mut rules = Vec::new();
    for cidr in options.peerings.cidrs_for_scope(PeeringScope::Control) {
        rules.push(ShelterDeploySecurityGroupRule::ingress(
            format!("control_8006_peer_{}", sanitize_rule_name_component(&cidr)),
            "8006/8006",
            cidr,
        ));
    }
    for cidr in options.peerings.cidrs_for_scope(PeeringScope::Status) {
        rules.push(ShelterDeploySecurityGroupRule::ingress(
            format!(
                "status_{DAEMON_STATUS_PORT}_peer_{}",
                sanitize_rule_name_component(&cidr)
            ),
            format!("{0}/{0}", DAEMON_STATUS_PORT),
            cidr,
        ));
    }
    for cidr in options.peerings.cidrs_for_scope(PeeringScope::AgentCard) {
        rules.push(ShelterDeploySecurityGroupRule::ingress(
            format!(
                "agent_card_{AGENT_CARD_PORT}_peer_{}",
                sanitize_rule_name_component(&cidr)
            ),
            format!("{0}/{0}", AGENT_CARD_PORT),
            cidr,
        ));
    }
    if spec.deploys_debug_image() || spec.service.ssh {
        for cidr in options.peerings.cidrs_for_scope(PeeringScope::Ssh) {
            rules.push(ShelterDeploySecurityGroupRule::ingress(
                format!("ssh_22_peer_{}", sanitize_rule_name_component(&cidr)),
                "22/22",
                cidr,
            ));
        }
    }
    for cp in &spec.service.connect {
        let port = cp.port();
        for cidr in connect_peer_cidrs(options) {
            rules.push(ShelterDeploySecurityGroupRule::ingress(
                format!(
                    "connect_{port}_peer_{}",
                    sanitize_rule_name_component(&cidr)
                ),
                format!("{0}/{0}", port),
                cidr,
            ));
        }
    }
    let mesh_ports = confidential_ports(&spec.service.ports, &spec.service.connect);
    let peer_mesh_cidrs = options
        .mesh_peer_cidrs
        .iter()
        .cloned()
        .chain(options.peerings.cidrs_for_scope(PeeringScope::Mesh))
        .collect::<BTreeSet<_>>();
    for port in mesh_ports.iter() {
        for cidr in &peer_mesh_cidrs {
            rules.push(ShelterDeploySecurityGroupRule::ingress(
                format!("mesh_{port}_peer_{}", sanitize_rule_name_component(cidr)),
                format!("{0}/{0}", port),
                cidr.clone(),
            ));
        }
    }
    rules
}

fn connect_peer_cidrs(options: &ShelterRenderOptions) -> Vec<String> {
    // Managed guests receive routes to peer connect endpoints in their service
    // directory. Admit those exact managed-peer addresses at both the workload
    // and load balancer. Explicit mesh-only peerings keep their scoped access.
    options
        .peerings
        .cidrs_for_scope(PeeringScope::Connect)
        .into_iter()
        .chain(options.mesh_peer_cidrs.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn sanitize_rule_name_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

#[derive(Debug, Serialize)]
struct ShelterSlbConfig {
    enabled: bool,
    slb_type: confidential_agent_core::spec::SlbType,
    ports: Vec<u16>,
    allowed_cidrs: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ShelterFileMapping {
    source: PathBuf,
    destination: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    executable: bool,
}

#[derive(Debug, Serialize)]
struct ShelterSecurity {
    harden: ShelterHarden,
    trustiflux: ShelterTrustiflux,
    tng: bool,
    disk: ShelterCryptpilotDisk,
}

impl ShelterSecurity {
    fn challenge_defaults(assets: &GuestAssets, spec: &AgentSpec) -> Self {
        Self {
            harden: ShelterHarden {
                enabled: true,
                // Full Cryptpilot hardening removes openssh-server. Instance SSH
                // still uses attested credentials and its image-provided service.
                mode: if spec.deploys_debug_image() || spec.service.ssh {
                    "partial".to_string()
                } else {
                    "full".to_string()
                },
                ssh_key: spec
                    .build
                    .variants
                    .debug
                    .as_ref()
                    .and_then(|debug| {
                        spec.deploys_debug_image()
                            .then(|| debug.ssh_public_key.clone())
                    })
                    .flatten(),
            },
            trustiflux: ShelterTrustiflux::challenge_defaults(),
            tng: false,
            disk: ShelterCryptpilotDisk::writable_layer_defaults(assets, spec),
        }
    }
}

#[derive(Debug, Serialize)]
struct ShelterHarden {
    enabled: bool,
    mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ssh_key: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct ShelterCryptpilotDisk {
    fde_config_file: PathBuf,
    rootfs: ShelterCryptpilotRootfs,
    #[serde(skip_serializing_if = "Option::is_none")]
    uki_append_cmdline: Option<String>,
}

impl ShelterCryptpilotDisk {
    fn writable_layer_defaults(assets: &GuestAssets, spec: &AgentSpec) -> Self {
        Self {
            fde_config_file: assets.fde_config_file.clone(),
            // Shelter drives reference-value extraction off
            // `security.disk.rootfs.integrity`.
            rootfs: ShelterCryptpilotRootfs { integrity: true },
            // An explicit Shelter append string replaces its default console
            // arguments. CA's append option must preserve those boot diagnostics.
            uki_append_cmdline: spec
                .build
                .kernel_cmdline_append
                .as_ref()
                .map(|extra| format!("console=tty0 console=ttyS0,115200n8 {extra}")),
        }
    }
}

#[derive(Debug, Serialize)]
struct ShelterCryptpilotRootfs {
    integrity: bool,
}

#[derive(Debug, Serialize)]
struct ShelterTrustiflux {
    cdh: ShelterCdh,
    aa: ShelterAa,
    api_server: ShelterApiServer,
}

impl ShelterTrustiflux {
    fn challenge_defaults() -> Self {
        Self {
            cdh: ShelterCdh {
                enabled: true,
                socket: "unix:///run/confidential-containers/cdh.sock".to_string(),
                kbc: ShelterCdhKbc {
                    name: Some("cc_kbc".to_string()),
                    url: Some("http://127.0.0.1:8081".to_string()),
                },
            },
            aa: ShelterAa {
                enabled: true,
                token_configs: ShelterAaTokenConfigs {
                    coco_as: ShelterUrl {
                        url: Some("http://127.0.0.1:8081/api/attestation-service".to_string()),
                    },
                    kbs: ShelterUrl {
                        url: Some("http://127.0.0.1:8081/api".to_string()),
                    },
                },
                aa_instance: ShelterAaInstance {
                    instance_type: Some("aliyun_ecs".to_string()),
                    heartbeat: ShelterHeartbeat {
                        enabled: false,
                        trustee_url: None,
                    },
                },
            },
            api_server: ShelterApiServer {
                enabled: true,
                bind: Some("0.0.0.0:8006".to_string()),
                enable_cdh: true,
                enable_aa: true,
                allow_remote_get_evidence: true,
                allow_remote_resource_injection: true,
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct ShelterCdh {
    enabled: bool,
    socket: String,
    kbc: ShelterCdhKbc,
}

#[derive(Debug, Serialize)]
struct ShelterCdhKbc {
    url: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Serialize)]
struct ShelterAa {
    enabled: bool,
    token_configs: ShelterAaTokenConfigs,
    aa_instance: ShelterAaInstance,
}

#[derive(Debug, Serialize)]
struct ShelterAaTokenConfigs {
    coco_as: ShelterUrl,
    kbs: ShelterUrl,
}

#[derive(Debug, Serialize)]
struct ShelterUrl {
    url: Option<String>,
}

#[derive(Debug, Serialize)]
struct ShelterAaInstance {
    instance_type: Option<String>,
    heartbeat: ShelterHeartbeat,
}

#[derive(Debug, Serialize)]
struct ShelterHeartbeat {
    enabled: bool,
    trustee_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct ShelterApiServer {
    enabled: bool,
    bind: Option<String>,
    enable_cdh: bool,
    enable_aa: bool,
    allow_remote_get_evidence: bool,
    allow_remote_resource_injection: bool,
}

#[derive(Debug, Serialize)]
struct ShelterRuntimeDocument {
    default_target: &'static str,
    targets: BTreeMap<&'static str, ShelterRuntimeDocumentTarget>,
}

#[derive(Debug, Serialize)]
struct ShelterRuntimeDocumentTarget {
    provider: &'static str,
    tee: &'static str,
    attestation: &'static str,
    provider_options: ShelterDeployConfig,
}

#[derive(Debug, Serialize)]
struct ShelterDeployConfig {
    name: String,
    region: String,
    zone_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ip: Option<String>,
    instance_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_size: Option<u32>,
    security_group: ShelterDeploySecurityGroup,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ShelterDeployImageConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vpc_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vswitch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    security_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_data: Option<String>,
    tags: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replicas: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slb: Option<ShelterSlbConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployer_cidr: Option<String>,
}

#[derive(Debug, Serialize)]
struct ShelterDeploySecurityGroup {
    rules: Vec<ShelterDeploySecurityGroupRule>,
}

#[derive(Debug, Serialize)]
struct ShelterDeploySecurityGroupRule {
    name: String,
    #[serde(rename = "type")]
    rule_type: String,
    protocol: String,
    #[serde(rename = "port")]
    port_range: String,
    cidr: String,
    policy: String,
    priority: u32,
    nic_type: String,
}

impl ShelterDeploySecurityGroupRule {
    fn ingress(
        name: impl Into<String>,
        port_range: impl Into<String>,
        cidr: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            rule_type: "ingress".to_string(),
            protocol: "tcp".to_string(),
            port_range: port_range.into(),
            cidr: cidr.into(),
            policy: "accept".to_string(),
            priority: 1,
            nic_type: "intranet".to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
struct ShelterDeployImageConfig {
    name: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub fn attestation_mode_name(mode: AttestationMode) -> &'static str {
    match mode {
        AttestationMode::Challenge => "challenge",
        AttestationMode::Trustee => "trustee",
    }
}

fn shelter_cc(tee: AttestationTee) -> &'static str {
    match tee {
        AttestationTee::Tdx => "tdx",
    }
}

#[cfg(test)]
mod tests;
