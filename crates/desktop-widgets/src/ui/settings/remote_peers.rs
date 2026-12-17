use zenpie_api::{AddPeerRequest, NetworkZone, PeerInfo};
use crate::federation::{infer_network_zone, looks_like_pairing_uri, parse_connect_input};
use crate::session::{
    Command, ConnectRemoteRequest, UpdateRemoteServerRequest, WorkspaceServerSummary,
};

pub const REMOTE_SERVERS_PAGE_STATE_KEY: &str = "settings-remote-servers-page-state";

pub enum PeerDrawerOpenTarget {
    Create,
    EditWorkspace {
        server: WorkspaceServerSummary,
        peer: Option<PeerInfo>,
    },
    EditPeer(PeerInfo),
}

#[derive(Debug)]
pub struct PeerFormState {
    pub open: bool,
    pub editing_id: Option<String>,
    pub is_workspace_server: bool,
    pub has_peer: bool,
    pub manageable: bool,
    pub confirm_remove: bool,
    pub pairing_input: String,
    pub pairing_hint: Option<String>,
    pub id: String,
    pub name: String,
    pub zone_idx: usize,
    pub env: String,
    pub inference_url: String,
    pub admin_url: String,
    pub admin_key: String,
    pub api_key: String,
    pub proxy: String,
    pub enabled: bool,
    pub allow_insecure_http: bool,
    pub error: Option<String>,
}

impl Default for PeerFormState {
    fn default() -> Self {
        Self {
            open: false,
            editing_id: None,
            is_workspace_server: false,
            has_peer: false,
            manageable: false,
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: String::new(),
            name: String::new(),
            zone_idx: 0,
            env: String::new(),
            inference_url: String::new(),
            admin_url: String::new(),
            admin_key: String::new(),
            api_key: String::new(),
            proxy: String::new(),
            enabled: true,
            allow_insecure_http: false,
            error: None,
        }
    }
}

pub fn zone_to_idx(zone: NetworkZone) -> usize {
    match zone {
        NetworkZone::Local => 1,
        NetworkZone::Intranet => 2,
        _ => 3,
    }
}

impl PeerFormState {
    pub fn open_create(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub fn open_workspace_server(
        &mut self,
        srv: &WorkspaceServerSummary,
        matched_peer: Option<&PeerInfo>,
    ) {
        let env = srv
            .env
            .clone()
            .or_else(|| matched_peer.and_then(|p| p.env.clone()))
            .unwrap_or_default();
        let admin_url = srv
            .admin_url
            .clone()
            .or_else(|| matched_peer.and_then(|p| p.admin_url.clone()))
            .unwrap_or_default();
        let allow_insecure_http = matched_peer.map_or_else(
            || srv.inference_url.starts_with("http://") || admin_url.starts_with("http://"),
            |p| p.allow_insecure_http,
        );
        *self = Self {
            open: true,
            editing_id: Some(srv.id.clone()),
            is_workspace_server: true,
            has_peer: matched_peer.is_some(),
            manageable: srv.manageable,
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: srv.id.clone(),
            name: srv.name.clone(),
            zone_idx: zone_to_idx(srv.zone),
            env,
            inference_url: srv.inference_url.clone(),
            admin_url,
            admin_key: String::new(),
            api_key: String::new(),
            proxy: matched_peer
                .and_then(|p| p.proxy.clone())
                .unwrap_or_default(),
            enabled: matched_peer.is_some_and(|p| p.enabled),
            allow_insecure_http,
            error: None,
        };
    }

    pub fn open_peer(&mut self, peer: &PeerInfo) {
        *self = Self {
            open: true,
            editing_id: Some(peer.id.clone()),
            is_workspace_server: false,
            has_peer: true,
            manageable: false,
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone_idx: zone_to_idx(peer.zone),
            env: peer.env.clone().unwrap_or_default(),
            inference_url: peer.inference_url.clone(),
            admin_url: peer.admin_url.clone().unwrap_or_default(),
            admin_key: String::new(),
            api_key: String::new(),
            proxy: peer.proxy.clone().unwrap_or_default(),
            enabled: peer.enabled,
            allow_insecure_http: peer.allow_insecure_http,
            error: None,
        };
    }

    
    pub fn apply_pairing_input(&mut self) {
        let raw = self.pairing_input.trim().to_string();
        if raw.is_empty() {
            self.pairing_hint = None;
            return;
        }
        let is_uri =
            looks_like_pairing_uri(&raw) || raw.to_ascii_lowercase().starts_with("zenpie://");
        match parse_connect_input(&raw) {
            Ok(parsed) => {
                if self.editing_id.is_none() && !parsed.id.is_empty() {
                    self.id = parsed.id;
                }
                if !parsed.name.is_empty() {
                    self.name = parsed.name;
                }
                self.inference_url = parsed.inference_url;
                self.admin_url = parsed.admin_url;
                self.zone_idx = zone_to_idx(parsed.zone);
                self.allow_insecure_http = parsed.allow_insecure_http;
                if let Some(api_key) = parsed.api_key {
                    self.api_key = api_key;
                }
                if let Some(admin_key) = parsed.admin_key {
                    self.admin_key = admin_key;
                }
                self.error = None;
                if parsed.from_pairing_uri {
                    if raw.contains("key=") {
                        self.pairing_input.clear();
                        self.pairing_hint =
                            Some("已自动识别配对串并填入下方字段（明文密钥已清除）".into());
                    } else {
                        self.pairing_hint = Some("已自动识别配对串并填入下方字段".into());
                    }
                } else {
                    self.pairing_hint = Some("已根据地址自动推导接口地址与网络范围".into());
                }
            }
            Err(err) => {
                if is_uri {
                    if raw.contains("key=") {
                        self.pairing_input.clear();
                    }
                    self.pairing_hint = None;
                    self.error = Some(err.to_string());
                } else {
                    self.pairing_hint = None;
                }
            }
        }
    }

    pub fn build_command(&self) -> Result<Command, String> {
        let name = self.name.trim().to_string();
        let inference_url = self.inference_url.trim().to_string();
        if inference_url.is_empty() {
            return Err("请填写远程服务器的 AI 接口地址".into());
        }
        let env_str = self.env.trim().to_string();
        let env = (!env_str.is_empty()).then_some(env_str);
        let admin_str = self.admin_url.trim().to_string();
        let admin_url = (!admin_str.is_empty()).then_some(admin_str.clone());
        let admin_key_str = self.admin_key.trim().to_string();
        let proxy_str = self.proxy.trim().to_string();
        let proxy = (!proxy_str.is_empty()).then_some(proxy_str);
        let api_key_str = self.api_key.trim().to_string();
        let zone = match self.zone_idx {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };

        if let Some(existing_id) = &self.editing_id {
            if self.enabled
                && !self.has_peer
                && !self.manageable
                && api_key_str.is_empty()
                && admin_key_str.is_empty()
            {
                return Err("开启本机调用需填写 AI 调用密钥，或先填写管理密钥自动签发".into());
            }
            return Ok(Command::UpdateRemoteServer(UpdateRemoteServerRequest {
                id: existing_id.clone(),
                name,
                zone,
                env,
                inference_url,
                admin_url,
                admin_key: (!admin_key_str.is_empty()).then_some(admin_key_str),
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                proxy,
                enabled: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
            }));
        }

        let id = self.id.trim().to_string();
        let valid_id = !id.is_empty()
            && id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
        if !valid_id {
            return Err("服务器标识必填，且仅限小写字母、数字、- 与 _".into());
        }
        if !admin_key_str.is_empty() {
            let resolved_admin = if admin_str.is_empty() {
                inference_url.clone()
            } else {
                admin_str
            };
            let resolved_zone = zone.unwrap_or_else(|| infer_network_zone(&resolved_admin));
            return Ok(Command::ConnectRemoteServer(ConnectRemoteRequest {
                id: Some(id.clone()),
                name: if name.is_empty() { id } else { name },
                zone: resolved_zone,
                inference_url,
                admin_url: resolved_admin,
                admin_key: admin_key_str,
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                allow_local_forwarding: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
                switch_immediately: false,
            }));
        }
        if api_key_str.is_empty() {
            return Err("请填写该远程服务器的 AI 调用密钥，或填写管理密钥自动签发".into());
        }
        Ok(Command::AddPeer(AddPeerRequest {
            id: id.clone(),
            name: if name.is_empty() { id } else { name },
            zone,
            env,
            inference_url,
            admin_url,
            api_key: api_key_str,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        }))
    }

    pub fn build_remove_command(&self) -> Option<Command> {
        let id = self.editing_id.clone()?;
        if self.is_workspace_server {
            Some(Command::RemoveRemoteServer { id })
        } else {
            Some(Command::RemovePeer { id })
        }
    }
}

pub mod drawer;
