//! The builder's MCP server: Streamable HTTP on 127.0.0.1, one bearer token per run.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use ha::HomeAssistant;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::context::{RunContext, random_token};
use crate::event::PlanProposal;
use crate::library::Library;
use crate::tools::{
    ApproveWriteParams, DeclineParams, HaEntitiesParams, HaEntityParams, HaServicesParams,
    LibrarySearchParams, Shared, ToolError, Tools, WorkspaceEditParams, WorkspaceListParams,
    WorkspaceReadParams, WorkspaceRemoveParams, WorkspaceSearchParams, WorkspaceWriteParams,
    render,
};

type RunService = StreamableHttpService<BuilderMcp, LocalSessionManager>;

/// What the build loop needs to point an agent at the server for one run.
#[derive(Debug, Clone)]
pub struct RunAccess {
    pub token: String,
    pub url: String,
}

struct Run {
    service: RunService,
    cancel: CancellationToken,
}

type Runs = Arc<Mutex<HashMap<[u8; 32], Arc<Run>>>>;

pub struct McpServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    runs: Runs,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl McpServer {
    /// Binds `addr` (use port 0 in tests) and serves until `shutdown`.
    ///
    /// # Errors
    /// The address cannot be bound.
    pub async fn start(
        addr: SocketAddr,
        ha: Arc<dyn HomeAssistant>,
        library: Library,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let runs: Runs = Arc::default();
        let stop = CancellationToken::new();
        let app = Router::new().fallback(route).with_state(runs.clone());
        let signal = stop.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { signal.cancelled().await })
                .await;
        });
        Ok(Self {
            addr,
            shared: Arc::new(Shared { ha, library }),
            runs,
            stop,
            task,
        })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Opens the server to one run and returns its token and URL.
    #[must_use]
    pub fn register_run(&self, ctx: Arc<RunContext>) -> RunAccess {
        let token = random_token();
        let cancel = self.stop.child_token();
        let tools = Tools::new(self.shared.clone(), ctx);
        let service = StreamableHttpService::new(
            move || Ok(BuilderMcp::new(tools.clone())),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default().with_cancellation_token(cancel.child_token()),
        );
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key(&token), Arc::new(Run { service, cancel }));
        RunAccess {
            url: format!("http://{}/mcp", self.addr),
            token,
        }
    }

    /// Ends a run's sessions; its token stops working.
    pub fn unregister_run(&self, token: &str) {
        let run = self
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key(token));
        if let Some(run) = run {
            run.cancel.cancel();
        }
    }

    pub async fn shutdown(self) {
        self.stop.cancel();
        let _ = self.task.await;
    }
}

/// Writes `mcp.json` for Claude Code: the builder server and its bearer token. The file is
/// readable by the owner and group only.
///
/// # Errors
/// The file cannot be written.
pub fn write_mcp_config(path: &Path, access: &RunAccess) -> std::io::Result<()> {
    let config = json!({"mcpServers": {"builder": {
        "type": "http",
        "url": access.url,
        "headers": {"Authorization": format!("Bearer {}", access.token)},
    }}});
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the mcp config path has no file name"))?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    rootfs::Tree::open(dir)?.write(
        Path::new(name),
        &serde_json::to_vec_pretty(&config)?,
        rootfs::WriteOpts::new(0o640),
    )
}

fn key(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

async fn route(State(runs): State<Runs>, request: Request) -> Response {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let run = token.and_then(|t| {
        runs.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key(t))
            .cloned()
    });
    let Some(run) = run else {
        return (StatusCode::UNAUTHORIZED, "A run token is required.").into_response();
    };
    run.service.handle(request).await.map(Body::new)
}

/// The rmcp handler: each method hands its arguments to the shared `Tools`.
#[derive(Clone)]
struct BuilderMcp {
    tools: Tools,
    tool_router: ToolRouter<Self>,
}

impl BuilderMcp {
    fn new(tools: Tools) -> Self {
        Self {
            tools,
            tool_router: Self::tool_router(),
        }
    }
}

// The tool methods return `Result` because the tool macro requires it.
#[allow(clippy::unnecessary_wraps)]
fn reply(result: Result<Value, ToolError>) -> Result<CallToolResult, ErrorData> {
    Ok(match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(render(&value))]),
        Err(ToolError(message)) => CallToolResult::error(vec![ContentBlock::text(message)]),
    })
}

#[tool_router]
impl BuilderMcp {
    #[tool(
        description = "List Home Assistant entities, optionally by domain, area or search text.",
        annotations(read_only_hint = true)
    )]
    async fn ha_entities(
        &self,
        Parameters(p): Parameters<HaEntitiesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.ha_entities(p).await)
    }

    #[tool(
        description = "One entity's state, attributes, area and device.",
        annotations(read_only_hint = true)
    )]
    async fn ha_entity(
        &self,
        Parameters(p): Parameters<HaEntityParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.ha_entity(p).await)
    }

    #[tool(description = "List the areas.", annotations(read_only_hint = true))]
    async fn ha_areas(&self) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.ha_areas().await)
    }

    #[tool(
        description = "Home Assistant's services with their fields and targets, optionally for one domain.",
        annotations(read_only_hint = true)
    )]
    async fn ha_services(
        &self,
        Parameters(p): Parameters<HaServicesParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.ha_services(p).await)
    }

    #[tool(
        description = "Home Assistant's version, time zone, unit system, language and country.",
        annotations(read_only_hint = true)
    )]
    async fn ha_config(&self) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.ha_config().await)
    }

    #[tool(
        description = "The app being built: its id, current version and manifest, files, and owned entities changed in Home Assistant.",
        annotations(read_only_hint = true)
    )]
    async fn app_current(&self) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.offload(Tools::app_current).await)
    }

    #[tool(
        description = "The app's owned automations, scripts and helpers as read back from Home Assistant.",
        annotations(read_only_hint = true)
    )]
    async fn app_owned(&self) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.call("app_owned", Value::Null).await)
    }

    #[tool(
        description = "Find the sample apps closest to a description: their prompts, manifests and checks.",
        annotations(read_only_hint = true)
    )]
    async fn library_search(
        &self,
        Parameters(p): Parameters<LibrarySearchParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(Ok(self.tools.library_search(&p)))
    }

    #[tool(
        description = "List the files and folders of the app's workspace.",
        annotations(read_only_hint = true)
    )]
    async fn workspace_list(
        &self,
        Parameters(p): Parameters<WorkspaceListParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_list(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Read a file of the app's workspace.",
        annotations(read_only_hint = true)
    )]
    async fn workspace_read(
        &self,
        Parameters(p): Parameters<WorkspaceReadParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_read(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Search the app's workspace files with a regular expression.",
        annotations(read_only_hint = true)
    )]
    async fn workspace_search(
        &self,
        Parameters(p): Parameters<WorkspaceSearchParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_search(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Write a whole file in the app's workspace: its path and its full content. Makes the folders it needs.",
        annotations(read_only_hint = false)
    )]
    async fn workspace_write(
        &self,
        Parameters(p): Parameters<WorkspaceWriteParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_write(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Change one place in a file of the app's workspace: old is the exact text to replace, which must appear once; new replaces it.",
        annotations(read_only_hint = false)
    )]
    async fn workspace_edit(
        &self,
        Parameters(p): Parameters<WorkspaceEditParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_edit(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Remove one file of the app's workspace, such as an owned file the app no longer owns. Not a folder.",
        annotations(read_only_hint = false)
    )]
    async fn workspace_remove(
        &self,
        Parameters(p): Parameters<WorkspaceRemoveParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(
            self.tools
                .offload(move |tools| tools.workspace_remove(&p))
                .await
                .and_then(|result| result),
        )
    }

    #[tool(
        description = "Run the builder's checks on the app now. This does not count as a correction round.",
        annotations(read_only_hint = true)
    )]
    async fn run_checks(&self) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.run_checks().await)
    }

    #[tool(
        description = "Decline a request that cannot be an app, with the reason for the person. Builds nothing.",
        annotations(read_only_hint = false)
    )]
    async fn decline(
        &self,
        Parameters(p): Parameters<DeclineParams>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(Ok(self.tools.decline(p)))
    }

    #[tool(
        description = "In the plan turn: state the plan (request restated, entities resolved, draft manifest), then end your turn.",
        annotations(read_only_hint = false)
    )]
    async fn propose_plan(
        &self,
        Parameters(p): Parameters<PlanProposal>,
    ) -> Result<CallToolResult, ErrorData> {
        reply(self.tools.propose_plan(p).await)
    }

    #[tool(
        description = "The builder's permission prompt for file writes. Only the agent's permission system calls it.",
        annotations(read_only_hint = false)
    )]
    async fn approve_write(
        &self,
        Parameters(p): Parameters<ApproveWriteParams>,
    ) -> Result<CallToolResult, ErrorData> {
        // The size check walks the workspace, so it runs off the async executor.
        reply(
            self.tools
                .offload(move |tools| tools.approve_write(&p))
                .await,
        )
    }
}

#[allow(clippy::unused_async_trait_impl)]
// No `version`: rmcp then reports this crate's version, which is the add-on's.
#[tool_handler(router = self.tool_router, name = "builder")]
impl ServerHandler for BuilderMcp {}
