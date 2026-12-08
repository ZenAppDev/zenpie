//! 两个黄页抽屉的后台命令。读取缓存与联网刷新分别发布，入库操作由各自宿主提交。

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, skills_discovery as skills};
use zenpie_api::mcp_registry as mcp;
use zenpie_client::AdminClient;

#[derive(Debug)]
pub(crate) enum Request {
    McpSearch(mcp::Search),
    McpPreview(mcp::PreviewRequest),
    McpConfirm(mcp::Confirm),
    SkillsSearch {
        query: String,
        force: bool,
    },
    SkillsDiscover {
        repository: String,
        skill: Option<String>,
    },
    SkillsReview {
        repository: Arc<skills::RepositorySkills>,
        path: String,
    },
    SkillsConfirm {
        plugin: String,
        review: Arc<skills::Review>,
        agents: Vec<String>,
    },
}

#[derive(Debug)]
pub(crate) enum Response {
    McpPage(mcp::SearchPage),
    McpPreview(mcp::Preview),
    SkillsPage(Option<skills::SearchPage>),
    SkillsCandidates(Arc<skills::RepositorySkills>),
    SkillsReview(Arc<skills::Review>),
    Added(String),
}

pub(crate) type Reply = UnboundedSender<(bool, Result<Response, String>)>;

pub(crate) async fn run(
    request: Request,
    admin: &AdminClient,
    host: &LocalHost,
    reply: Reply,
) -> Option<String> {
    let result = match request {
        Request::McpSearch(mut request) => {
            request.cache_only = true;
            if let Ok(page) = admin.mcp_registry_search(&request).await {
                if reply.send((false, Ok(Response::McpPage(page)))).is_err() {
                    return None;
                }
            }
            request.cache_only = false;
            admin
                .mcp_registry_search(&request)
                .await
                .map(Response::McpPage)
                .map_err(|e| e.to_string())
        }
        Request::McpPreview(request) => admin
            .mcp_registry_preview(&request)
            .await
            .map(Response::McpPreview)
            .map_err(|e| e.to_string()),
        Request::McpConfirm(request) => admin
            .mcp_registry_confirm(&request)
            .await
            .map(|added| {
                let message = match added.tool_count {
                    Some(count) => format!("{} 已添加，连通测试读取到 {count} 个工具", added.id),
                    None => format!("{} 已添加，连通测试未通过或当前插件未提供探活", added.id),
                };
                Response::Added(message)
            })
            .map_err(|e| e.to_string()),
        Request::SkillsSearch { query, force } => {
            if let Ok(page) = host.cached_skill_search(&query) {
                if reply.send((false, Ok(Response::SkillsPage(page)))).is_err() {
                    return None;
                }
            }
            host.search_skills(&query, force)
                .await
                .map(Response::SkillsPage)
                .map_err(|e| e.to_string())
        }
        Request::SkillsDiscover { repository, skill } => {
            match host.discover_skills(&repository, skill.as_deref()).await {
                Ok(repository) if repository.candidates().len() == 1 => host
                    .review_skill(&repository, &repository.candidates()[0])
                    .await
                    .map(|review| Response::SkillsReview(Arc::new(review)))
                    .map_err(|e| e.to_string()),
                Ok(repository) => Ok(Response::SkillsCandidates(Arc::new(repository))),
                Err(error) => Err(error.to_string()),
            }
        }
        Request::SkillsReview { repository, path } => host
            .review_skill(&repository, &path)
            .await
            .map(|review| Response::SkillsReview(Arc::new(review)))
            .map_err(|e| e.to_string()),
        Request::SkillsConfirm {
            plugin,
            review,
            agents,
        } => host
            .install_skill(&plugin, &review, agents)
            .map(|id| Response::Added(format!("{id} 已加入本机技能库")))
            .map_err(|e| e.to_string()),
    };
    let added = match &result {
        Ok(Response::Added(message)) => Some(message.clone()),
        _ => None,
    };
    let _ = reply.send((true, result));
    added
}
