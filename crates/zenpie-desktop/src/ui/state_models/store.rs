//! 模型页 `DesktopStore` 响应式命令桥接与异步副作用分发。

use gpui_kit::Context;
use zenpie_api::{AddPoolKeyRequest, ModelPolicyDto, RouterConfigDto};

use crate::hub::Request as HubRequest;
use crate::session::Command;
use crate::ui::state::{DesktopStore, StoreEvent};

impl DesktopStore {
    /// 启动 OAuth / 设备码浏览器授权第一步（Live 派发 `HubRequest::ProviderAuthorize`）。
    pub fn start_provider_oauth(
        &mut self,
        plugin: &str,
        provider: &str,
        method: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let (plugin_id, provider_id, resolved_method) =
            self.model.start_provider_oauth(plugin, provider, method);
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("oauth:authorize:{provider_id}"),
                HubRequest::ProviderAuthorize {
                    plugin: plugin_id,
                    provider: provider_id,
                    method: resolved_method,
                },
            );
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }

    /// 更新当前 OAuth 会话中的可选回调授权码输入。
    pub fn set_oauth_callback_code(&mut self, code: impl Into<String>, cx: &mut Context<Self>) {
        self.model.set_oauth_callback_code(code);
        cx.notify();
    }

    /// 执行 OAuth / 设备码授权第二步并入池（Live 派发 `HubRequest::ProviderFinish`）。
    pub fn finish_provider_oauth(
        &mut self,
        callback_input: &str,
        label: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self.model.finish_provider_oauth(callback_input, label);
        match res {
            Ok((plugin, provider, req)) => {
                if !self.model.is_demo() {
                    self.send_hub_request(
                        format!("oauth:finish:{provider}"),
                        HubRequest::ProviderFinish {
                            plugin,
                            provider,
                            req,
                        },
                    );
                } else if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Ok(())
            }
            Err(err) => {
                if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Err(err)
            }
        }
    }

    /// 取消当前 OAuth 授权流程。
    pub fn cancel_provider_oauth(&mut self, cx: &mut Context<Self>) {
        if self.model.oauth_flow.is_some() {
            self.model.cancel_provider_oauth();
            cx.notify();
        }
    }

    /// 打开 468px「添加自定义供应商」抽屉。
    pub fn open_custom_provider_drawer_new(&mut self, cx: &mut Context<Self>) {
        self.model.open_custom_provider_drawer_new();
        cx.notify();
    }

    /// 打开 468px「编辑自定义供应商」抽屉。
    pub fn open_custom_provider_drawer_edit(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let ok = self.model.open_custom_provider_drawer_edit(id);
        if ok {
            cx.notify();
        }
        ok
    }

    /// 关闭自定义 `provider-std` 抽屉。
    pub fn close_custom_provider_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.custom_provider_drawer.is_some() {
            self.model.close_custom_provider_drawer();
            cx.notify();
        }
    }

    /// 切换自定义供应商草稿协议。
    pub fn set_custom_provider_protocol(&mut self, protocol: &str, cx: &mut Context<Self>) {
        self.model.set_custom_provider_protocol(protocol);
        cx.notify();
    }

    /// 保存自定义 `provider-std` 实例（Live 派发 `SaveProviderStdInstance`，若有首把 Key 同步派发 `AddPoolKey`）。
    pub fn save_custom_provider(
        &mut self,
        id: &str,
        label: &str,
        protocol: &str,
        base_url: &str,
        initial_api_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self
            .model
            .save_custom_provider(id, label, protocol, base_url, initial_api_key);
        match res {
            Ok(plan) => {
                if !self.model.is_demo() {
                    self.send_hub_request(
                        format!("provider_std:save:{}", plan.id),
                        HubRequest::SaveProviderStdInstance {
                            id: plan.id.clone(),
                            label: plan.label.clone(),
                            protocol: plan.protocol,
                            base_url: plan.base_url,
                        },
                    );
                    if let Some(secret) = plan.initial_api_key {
                        self.send_hub_request(
                            format!("provider_std:key:{}", plan.id),
                            HubRequest::AddPoolKey {
                                plugin: "provider-std".to_string(),
                                pool: plan.id,
                                req: AddPoolKeyRequest {
                                    label: format!("{} 默认密钥", plan.label),
                                    secret,
                                    weight: 1,
                                    priority: 0,
                                },
                            },
                        );
                    }
                } else if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
                Ok(())
            }
            Err(err) => {
                cx.notify();
                Err(err)
            }
        }
    }

    /// 删除指定 `provider-std` 自定义实例（Live 派发 `DeleteProviderStdInstance`）。
    pub fn delete_provider_std_instance(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let deleted = self.model.delete_provider_std_instance(id);
        if deleted {
            if !self.model.is_demo() {
                self.send_hub_request(
                    format!("provider_std:delete:{id}"),
                    HubRequest::DeleteProviderStdInstance { id: id.to_string() },
                );
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
        deleted
    }

    /// 向指定 `(plugin, pool)` 添加一把密钥（Live 派发 `HubRequest::AddPoolKey`）。
    pub fn add_pool_key(
        &mut self,
        plugin: &str,
        pool: &str,
        label: &str,
        secret: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self.model.add_pool_key_local(plugin, pool, label, secret)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:add:{pool}"),
                HubRequest::AddPoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    req,
                },
            );
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 原地编辑单把密钥备注或轮换密钥明文（Live 派发 `HubRequest::UpdatePoolKey`）。
    pub fn update_pool_key(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        label: Option<&str>,
        secret: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self
            .model
            .update_pool_key(plugin, pool, key_id, label, secret)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:update:{pool}:{key_id}"),
                HubRequest::UpdatePoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    key_id,
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 持久化更新单把密钥优先级（Live 派发 `HubRequest::UpdatePoolKey { priority: Some(..), .. }`）。
    pub fn update_pool_key_priority(
        &mut self,
        plugin: &str,
        pool: &str,
        key_id: u64,
        priority: u32,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let req = self
            .model
            .update_pool_key_priority(plugin, pool, key_id, priority)?;
        if !self.model.is_demo() {
            self.send_hub_request(
                format!("keypool:priority:{pool}:{key_id}"),
                HubRequest::UpdatePoolKey {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    key_id,
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 将指定供应商的主模型绑定至已接管 Agent（设置待同步态，Live 同步保存策略草稿）。
    pub fn assign_pool_primary_model_to_agent(
        &mut self,
        pool_id: &str,
        agent_or_plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, bool)> {
        let (plugin_id, policy, model_id, assigned) = self
            .model
            .assign_pool_primary_model_to_agent(pool_id, agent_or_plugin_id)?;
        if !self.model.is_demo() {
            self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Some((model_id, assigned))
    }

    /// 打开 468px「高级路由」抽屉。
    pub fn open_advanced_routing_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_advanced_routing_drawer();
        cx.notify();
    }

    /// 关闭 468px「高级路由」抽屉。
    pub fn close_advanced_routing_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.advanced_routing_drawer_open {
            self.model.close_advanced_routing_drawer();
            cx.notify();
        }
    }

    /// 保存「高级路由」抽屉的路由器配置与全局上下文策略（Live 同步发送 `SaveRouterConfig` + `SaveModelPolicy`）。
    pub fn save_advanced_routing(
        &mut self,
        router_config: RouterConfigDto,
        model_policy: ModelPolicyDto,
        cx: &mut Context<Self>,
    ) {
        self.model
            .save_advanced_routing(router_config.clone(), model_policy.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveRouterConfig(router_config));
            self.send_command(Command::SaveModelPolicy(model_policy));
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }
}
