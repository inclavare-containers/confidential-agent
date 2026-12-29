use confidential_agent_core::peerings::{PeeringEntry, PeeringRole, PeeringsFile};
use confidential_agent_core::spec::AgentSpec;
use confidential_agent_shelter::{
    render_build_config, render_runtime_config, shelter_build_id, GuestAssets, ShelterRenderOptions,
};
use serde_yaml::{Mapping, Value};
use std::path::{Path, PathBuf};

const SPEC: &str = r#"
schema: confidential-agent/v1
service:
  id: openclaw
  ports: [18789]
  connect: [18789]
build:
  image_name: openclaw-agent
  resize: 30G
  packages:
    - nodejs
  scripts:
    - ./install.sh
  variants:
    release:
      enabled: true
    debug:
      enabled: true
      ssh_public_key: ./secrets/debug_ssh.pub
deploy:
  provider: aliyun
  image_variant: release
  instance_type: ecs.g8i.xlarge
  region: cn-beijing
  zone_id: cn-beijing-l
  disk_gb: 200
attestation:
  tee: tdx
  mode: challenge
  reference_values: rekor
  rekor:
    artifact_id: openclaw-agent
    artifact_type: uki
    slsa_generator: ./slsa-generator
resources: {}
"#;

fn assets() -> GuestAssets {
    GuestAssets {
        agentd_bin: PathBuf::from("/build/confidential-agentd"),
        agentd_service: PathBuf::from("/build/confidential-agentd.service"),
        gateway_bin: PathBuf::from("/build/cai-gateway"),
        gateway_service: PathBuf::from("/build/cai-gateway.service"),
        tng_service: PathBuf::from("/build/trusted-network-gateway.service"),
        fde_config_file: PathBuf::from("/build/fde.toml"),
        policy_default: PathBuf::from("/build/trustee-opa-default.rego"),
        policy_local_dev: PathBuf::from("/build/trustee-opa-local-dev.rego"),
        guest_setup_script: None,
        extra_files: Vec::new(),
    }
}

fn operator_peerings() -> PeeringsFile {
    PeeringsFile {
        version: 1,
        peerings: vec![PeeringEntry {
            label: "ops".to_string(),
            role: PeeringRole::Operator,
            cidr: "203.0.113.0/24".to_string(),
            scope: Vec::new(),
            note: None,
            added_at: None,
            added_by: None,
        }],
    }
}

fn mapping_get<'a>(mapping: &'a Mapping, key: &str) -> &'a Value {
    mapping
        .get(&Value::String(key.to_string()))
        .unwrap_or_else(|| panic!("missing YAML key '{key}'"))
}

fn mapping_contains(mapping: &Mapping, key: &str) -> bool {
    mapping.contains_key(&Value::String(key.to_string()))
}

fn render_yaml(spec: &AgentSpec) -> Value {
    let config = render_build_config(spec, &assets()).unwrap();
    let mut document: Value = serde_yaml::from_str(&config).unwrap();
    document
        .as_mapping_mut()
        .unwrap()
        .remove("artifact")
        .unwrap()
}

fn sequence_contains_str(sequence: &[Value], expected: &str) -> bool {
    sequence
        .iter()
        .any(|value| value.as_str() == Some(expected))
}

#[test]
fn spec_to_build_config_produces_valid_yaml() {
    let spec = AgentSpec::from_yaml(SPEC, Path::new("/project")).unwrap();
    let config = render_build_config(&spec, &assets()).unwrap();

    let parsed: serde_yaml::Value = serde_yaml::from_str(&config).unwrap();
    assert!(parsed.as_mapping().is_some());
    assert!(config.contains("packages"));
    assert!(config.contains("confidential-agentd"));
    assert!(parsed["artifact"]["packages"]["runtime"].is_sequence());
}

#[test]
fn spec_to_build_config_renders_release_and_debug_variant_matrix() {
    for (variant_name, harden_mode, ssh_key, includes_debug_runtime) in [
        ("release", "full", None, false),
        (
            "debug",
            "partial",
            Some("/project/secrets/debug_ssh.pub"),
            true,
        ),
    ] {
        let yaml = SPEC.replace(
            "image_variant: release",
            &format!("image_variant: {variant_name}"),
        );
        let spec = AgentSpec::from_yaml(&yaml, Path::new("/project")).unwrap();
        let parsed = render_yaml(&spec);
        let root = parsed.as_mapping().unwrap();

        assert!(!mapping_contains(root, "from"));
        assert!(!mapping_contains(root, "resize"));
        assert!(!mapping_contains(root, "variants"));

        let output = mapping_get(root, "image").as_mapping().unwrap();
        assert_eq!(
            mapping_get(output, "disk_size").as_str(),
            Some("30000000000")
        );

        let security = mapping_get(root, "security").as_mapping().unwrap();
        let harden = mapping_get(security, "harden").as_mapping().unwrap();
        assert_eq!(mapping_get(harden, "mode").as_str(), Some(harden_mode));
        match ssh_key {
            Some(expected) => assert_eq!(mapping_get(harden, "ssh_key").as_str(), Some(expected)),
            None => assert!(!mapping_contains(harden, "ssh_key")),
        }
        let security_disk = mapping_get(security, "disk").as_mapping().unwrap();
        let cryptpilot = security_disk;
        assert_eq!(
            mapping_get(cryptpilot, "fde_config_file").as_str(),
            Some("/build/fde.toml")
        );
        assert!(!mapping_contains(security, "disk-crypt"));

        let packages = mapping_get(root, "packages")["runtime"]
            .as_sequence()
            .unwrap();
        assert!(sequence_contains_str(packages, "nodejs"));
        assert!(sequence_contains_str(packages, "libtdx-verify"));
        assert_eq!(
            sequence_contains_str(packages, "openssh-server"),
            includes_debug_runtime
        );

        let services = mapping_get(root, "services")["enable"]
            .as_sequence()
            .unwrap();
        assert!(sequence_contains_str(
            services,
            "confidential-agentd.service"
        ));
        assert_eq!(
            sequence_contains_str(services, "sshd.service"),
            includes_debug_runtime
        );
    }
}

#[test]
fn spec_to_build_config_shelter_path_omits_from_and_variants_but_keeps_payload() {
    let spec = AgentSpec::from_yaml(SPEC, Path::new("/project")).unwrap();
    let parsed = render_yaml(&spec);
    let root = parsed.as_mapping().unwrap();

    assert!(!mapping_contains(root, "from"));
    assert!(!mapping_contains(root, "variants"));
    assert!(!mapping_contains(root, "resize"));

    let output = mapping_get(root, "image").as_mapping().unwrap();
    assert_eq!(
        mapping_get(output, "disk_size").as_str(),
        Some("30000000000")
    );

    let packages = mapping_get(root, "packages")["runtime"]
        .as_sequence()
        .unwrap();
    assert!(sequence_contains_str(packages, "nodejs"));
    assert!(sequence_contains_str(packages, "libtdx-verify"));

    let files = mapping_get(root, "files").as_sequence().unwrap();
    assert!(files.iter().any(|file| {
        let file = file.as_mapping().unwrap();
        mapping_get(file, "source").as_str() == Some("/build/confidential-agentd")
            && mapping_get(file, "destination").as_str()
                == Some("/usr/local/bin/confidential-agentd")
    }));
    assert!(files.iter().any(|file| {
        let file = file.as_mapping().unwrap();
        mapping_get(file, "source").as_str() == Some("/build/confidential-agentd.service")
            && mapping_get(file, "destination").as_str()
                == Some("/etc/systemd/system/confidential-agentd.service")
    }));

    let services = mapping_get(root, "services")["enable"]
        .as_sequence()
        .unwrap();
    assert!(sequence_contains_str(
        services,
        "confidential-agentd.service"
    ));
}

#[test]
fn spec_to_build_config_renders_cleanup_passthrough() {
    let yaml = SPEC.replace(
        "  packages:\n",
        "  cleanup:\n    remove_static_libs: false\n  packages:\n",
    );
    let spec = AgentSpec::from_yaml(&yaml, Path::new("/project")).unwrap();
    let parsed = render_yaml(&spec);
    let root = parsed.as_mapping().unwrap();

    let cleanup = mapping_get(root, "cleanup").as_mapping().unwrap();
    assert_eq!(mapping_get(cleanup, "keep")[0], "static_libs");
}

#[test]
fn spec_to_build_config_renders_container_passthrough() {
    let yaml = SPEC.replace(
        "  packages:\n",
        r#"  container:
    image: nousresearch/hermes-agent:v2026.6.5
    mode: runtime
    runtime: containerd
    name: hermes-agent
    pull: missing
    command: ["gateway", "run"]
    env:
      API_SERVER_ENABLED: "true"
      API_SERVER_HOST: 0.0.0.0
    working_dir: /opt/data
    network: true
    mounts:
      - source: /var/lib/hermes/data
        target: /opt/data
      - source: /var/lib/hermes/readonly
        target: /etc/hermes/readonly
        read_only: true
  packages:
"#,
    );
    let spec = AgentSpec::from_yaml(&yaml, Path::new("/project")).unwrap();
    let parsed = render_yaml(&spec);
    let root = parsed.as_mapping().unwrap();
    let container = mapping_get(root, "container").as_mapping().unwrap();

    assert_eq!(
        mapping_get(container, "image").as_str(),
        Some("nousresearch/hermes-agent:v2026.6.5")
    );
    assert_eq!(mapping_get(container, "mode").as_str(), Some("runtime"));
    assert_eq!(
        mapping_get(container, "runtime").as_str(),
        Some("containerd")
    );
    assert_eq!(
        mapping_get(container, "name").as_str(),
        Some("hermes-agent")
    );
    assert_eq!(mapping_get(container, "pull").as_str(), Some("missing"));
    assert_eq!(
        mapping_get(container, "working_directory").as_str(),
        Some("/opt/data")
    );
    assert_eq!(mapping_get(container, "network").as_bool(), Some(true));
    let mounts = mapping_get(container, "mounts").as_sequence().unwrap();
    assert_eq!(mounts.len(), 2);
    let rw_mount = mounts[0].as_mapping().unwrap();
    assert_eq!(
        mapping_get(rw_mount, "source").as_str(),
        Some("/var/lib/hermes/data")
    );
    assert_eq!(mapping_get(rw_mount, "target").as_str(), Some("/opt/data"));
    assert_eq!(mapping_get(rw_mount, "read_only").as_bool(), Some(false));
    let ro_mount = mounts[1].as_mapping().unwrap();
    assert_eq!(
        mapping_get(ro_mount, "source").as_str(),
        Some("/var/lib/hermes/readonly")
    );
    assert_eq!(
        mapping_get(ro_mount, "target").as_str(),
        Some("/etc/hermes/readonly")
    );
    assert_eq!(mapping_get(ro_mount, "read_only").as_bool(), Some(true));

    let command = mapping_get(container, "command").as_sequence().unwrap();
    assert!(sequence_contains_str(command, "gateway"));
    assert!(sequence_contains_str(command, "run"));

    let env = mapping_get(container, "environment").as_mapping().unwrap();
    assert_eq!(
        mapping_get(env, "API_SERVER_ENABLED").as_str(),
        Some("true")
    );
    assert_eq!(
        mapping_get(env, "API_SERVER_HOST").as_str(),
        Some("0.0.0.0")
    );
}

#[test]
fn runtime_selects_terraform_and_carries_peer_rules() {
    let spec = AgentSpec::from_yaml(SPEC, Path::new("/project")).unwrap();
    let config = render_runtime_config(
        &spec,
        &ShelterRenderOptions {
            peerings: operator_peerings(),
            ..Default::default()
        },
    )
    .unwrap();
    let parsed: Value = serde_yaml::from_str(&config).unwrap();
    let target = &parsed["targets"]["deploy"];
    assert_eq!(target["provider"], "terraform-alicloud");
    assert_eq!(target["tee"], "tdx");
    let deploy = target["provider_options"].as_mapping().unwrap();
    assert!(!mapping_contains(deploy, "terraform_dir"));
    assert_eq!(mapping_get(deploy, "region").as_str(), Some("cn-beijing"));
    assert_eq!(
        mapping_get(deploy, "zone_id").as_str(),
        Some("cn-beijing-l")
    );
    assert_eq!(
        mapping_get(deploy, "instance_type").as_str(),
        Some("ecs.g8i.xlarge")
    );
    assert_eq!(mapping_get(deploy, "disk_size").as_i64(), Some(200));
    assert!(!mapping_contains(deploy, "cc"));
    assert!(!mapping_contains(deploy, "tdx"));
    assert!(!mapping_contains(deploy, "security_group_ports"));
    assert!(!mapping_contains(deploy, "security_group_allowed_cidr"));

    let security_group = mapping_get(deploy, "security_group").as_mapping().unwrap();
    let rules = mapping_get(security_group, "rules").as_sequence().unwrap();
    assert!(rules.iter().any(|rule| {
        let rule = rule.as_mapping().unwrap();
        mapping_get(rule, "cidr").as_str() == Some("203.0.113.0/24")
            && mapping_get(rule, "port").as_str() == Some("8006/8006")
    }));
    assert!(rules.iter().any(|rule| {
        let rule = rule.as_mapping().unwrap();
        mapping_get(rule, "cidr").as_str() == Some("203.0.113.0/24")
            && mapping_get(rule, "port").as_str() == Some("18789/18789")
    }));
}

#[test]
fn shelter_build_id_is_deterministic() {
    let spec = AgentSpec::from_yaml(SPEC, Path::new("/project")).unwrap();
    let id1 = shelter_build_id(&spec);
    let id2 = shelter_build_id(&spec);
    assert_eq!(id1, id2);
    assert!(id1.contains("openclaw-agent"));
}

#[test]
fn shelter_build_id_changes_with_variant() {
    let spec_release = AgentSpec::from_yaml(SPEC, Path::new("/project")).unwrap();
    let spec_debug_yaml = SPEC.replace("image_variant: release", "image_variant: debug");
    let spec_debug = AgentSpec::from_yaml(&spec_debug_yaml, Path::new("/project")).unwrap();
    let id_release = shelter_build_id(&spec_release);
    let id_debug = shelter_build_id(&spec_debug);
    assert_ne!(id_release, id_debug);
}
