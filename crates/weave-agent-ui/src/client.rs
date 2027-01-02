// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! How the surfaces reach an agent plugin.
//!
//! [`AgentUiClient`] is one call: a fully qualified method and its JSON
//! parameters in, a JSON result or an error out. Weave's window implements it
//! over its control client ([`HostClient`], through
//! `ExtensionHost::call_control`, which the control server forwards to the
//! set's service child as a weave-node 1.4 `rpc` frame), and the tests over
//! [`crate::fake::FakeAgentPlugin`]. [`AgentUi`] puts the declaring set's
//! namespace and the contract's types on top, and holds every answer to the
//! contract's bounds before a surface sees it.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use gpui_kit::App;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value as J;
use weave_contracts::agent_ui::{
    Ack, AgentOptions, AgentOptionsParams, BlobChunk, BlobGet, BlobHash, DecisionAnswerParams, DecisionList,
    DecisionListParams, DecisionResolve, GrantList, GrantListParams, GrantSet, HistoryPage,
    HistoryPageParams, Limit, MAX_PAGE_ENTRIES, Method, PromptCancel, PromptSubmit, RunActionParams, RunList,
    RunListParams, SessionEdit, SessionEdited, SessionTree, SessionTreeParams, Submitted,
};
use weave_gpui_ext::ExtensionHost;

/// Why a call did not give a usable answer.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientError {
    /// The plugin (or the transport) answered with an error.
    Rpc { code: i64, message: String },
    /// The answer does not read as the contract's type.
    Decode { method: String, message: String },
    /// The answer breaks one of the contract's bounds.
    Limit { method: String, limit: Limit },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Rpc { code, message } => write!(f, "{message} ({code})"),
            ClientError::Decode { method, message } => write!(f, "{method}: unreadable answer: {message}"),
            ClientError::Limit { method, limit } => write!(f, "{method}: {limit}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// One call into an agent plugin's namespace: *method* is fully qualified
/// (`silk.history.page`).
pub trait AgentUiClient {
    fn call(&self, method: &str, params: J) -> Result<J, ClientError>;
}

impl<C: AgentUiClient + ?Sized> AgentUiClient for &C {
    fn call(&self, method: &str, params: J) -> Result<J, ClientError> {
        (**self).call(method, params)
    }
}

impl<C: AgentUiClient + ?Sized> AgentUiClient for Rc<C> {
    fn call(&self, method: &str, params: J) -> Result<J, ClientError> {
        (**self).call(method, params)
    }
}

/// [`AgentUiClient`] over the window's [`ExtensionHost`]: the call goes to
/// the window's control client, which forwards `<ns>.*` to the set.
///
/// The host needs the `App` for every call, so this borrows it for as long
/// as the client lives (one handler, one frame).
pub struct HostClient<'a> {
    host: Rc<dyn ExtensionHost>,
    cx: RefCell<&'a mut App>,
}

impl<'a> HostClient<'a> {
    pub fn new(host: Rc<dyn ExtensionHost>, cx: &'a mut App) -> Self {
        HostClient { host, cx: RefCell::new(cx) }
    }
}

impl AgentUiClient for HostClient<'_> {
    fn call(&self, method: &str, params: J) -> Result<J, ClientError> {
        let mut cx = self.cx.borrow_mut();
        self.host
            .call_control(method, params, &mut cx)
            .map_err(|e| ClientError::Rpc { code: e.code, message: e.message })
    }
}

/// The contract's methods in one namespace, typed and bounded.
#[derive(Clone, Debug)]
pub struct AgentUi<C> {
    client: C,
    namespace: String,
}

impl<C: AgentUiClient> AgentUi<C> {
    pub fn new(client: C, namespace: impl Into<String>) -> Self {
        AgentUi { client, namespace: namespace.into() }
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn client(&self) -> &C {
        &self.client
    }

    fn call<P: Serialize, R: DeserializeOwned>(&self, method: Method, params: &P) -> Result<R, ClientError> {
        let name = method.qualified(&self.namespace);
        let params = serde_json::to_value(params)
            .map_err(|e| ClientError::Decode { method: name.clone(), message: e.to_string() })?;
        let answer = self.client.call(&name, params)?;
        serde_json::from_value(answer)
            .map_err(|e| ClientError::Decode { method: name, message: e.to_string() })
    }

    fn limit(&self, method: Method, limit: Limit) -> ClientError {
        ClientError::Limit { method: method.qualified(&self.namespace), limit }
    }

    /// `history.page`, asking for at most [`MAX_PAGE_ENTRIES`] and refusing a
    /// page over the contract's bounds.
    pub fn history_page(&self, params: &HistoryPageParams) -> Result<HistoryPage, ClientError> {
        let params = cap_history_page(params);
        let page: HistoryPage = self.call(Method::HistoryPage, &params)?;
        page.check().map_err(|l| self.limit(Method::HistoryPage, l))?;
        Ok(page)
    }

    /// `blob.get`: refuses a request over 256 KiB before sending it, and an
    /// answer that is not the bytes asked for.
    pub fn blob_get(&self, params: &BlobGet) -> Result<Vec<u8>, ClientError> {
        params.check().map_err(|l| self.limit(Method::BlobGet, l))?;
        let chunk: BlobChunk = self.call(Method::BlobGet, params)?;
        decode_blob_chunk(&self.namespace, params, chunk)
    }

    /// The whole blob, chunk by chunk (what a test or an export does; the
    /// transcript fetches one chunk at a time as the user scrolls).
    pub fn blob_all(&self, hash: &BlobHash, size: u64) -> Result<Vec<u8>, ClientError> {
        let mut out = Vec::with_capacity(size as usize);
        for request in BlobGet::chunks(hash, 0, size) {
            out.extend(self.blob_get(&request)?);
        }
        Ok(out)
    }

    pub fn prompt_submit(&self, params: &PromptSubmit) -> Result<Submitted, ClientError> {
        self.call(Method::PromptSubmit, params)
    }

    pub fn prompt_cancel(&self, params: &PromptCancel) -> Result<Ack, ClientError> {
        self.call(Method::PromptCancel, params)
    }

    pub fn decision_list(&self, params: &DecisionListParams) -> Result<DecisionList, ClientError> {
        self.call(Method::DecisionList, params)
    }

    pub fn decision_resolve(&self, params: &DecisionResolve) -> Result<Ack, ClientError> {
        self.call(Method::DecisionResolve, params)
    }

    pub fn decision_answer(&self, params: &DecisionAnswerParams) -> Result<Ack, ClientError> {
        self.call(Method::DecisionAnswer, params)
    }

    pub fn run_list(&self, params: &RunListParams) -> Result<RunList, ClientError> {
        self.call(Method::RunList, params)
    }

    pub fn run_action(&self, params: &RunActionParams) -> Result<Ack, ClientError> {
        self.call(Method::RunAction, params)
    }

    pub fn grant_list(&self, params: &GrantListParams) -> Result<GrantList, ClientError> {
        self.call(Method::GrantList, params)
    }

    pub fn grant_set(&self, params: &GrantSet) -> Result<Ack, ClientError> {
        self.call(Method::GrantSet, params)
    }

    pub fn agent_options(&self, params: &AgentOptionsParams) -> Result<AgentOptions, ClientError> {
        self.call(Method::AgentOptions, params)
    }

    pub fn session_tree(&self, params: &SessionTreeParams) -> Result<SessionTree, ClientError> {
        self.call(Method::SessionTree, params)
    }

    pub fn session_edit(&self, params: &SessionEdit) -> Result<SessionEdited, ClientError> {
        self.call(Method::SessionEdit, params)
    }
}

/// Cap a `history.page` request's `limit` to [`MAX_PAGE_ENTRIES`].
pub fn cap_history_page(params: &HistoryPageParams) -> HistoryPageParams {
    let mut params = params.clone();
    params.limit = Some(params.limit.map_or(MAX_PAGE_ENTRIES as u32, |l| l.min(MAX_PAGE_ENTRIES as u32)));
    params
}

/// Decode and bound-check a `history.page` JSON response.
pub fn decode_history_page(namespace: &str, value: J) -> Result<HistoryPage, ClientError> {
    let name = Method::HistoryPage.qualified(namespace);
    let page: HistoryPage = serde_json::from_value(value)
        .map_err(|e| ClientError::Decode { method: name.clone(), message: e.to_string() })?;
    page.check().map_err(|limit| ClientError::Limit { method: name, limit })?;
    Ok(page)
}

/// Decode and validate a `blob.get` JSON response against its request.
pub fn decode_blob_response(namespace: &str, params: &BlobGet, value: J) -> Result<Vec<u8>, ClientError> {
    let name = Method::BlobGet.qualified(namespace);
    let chunk: BlobChunk = serde_json::from_value(value)
        .map_err(|e| ClientError::Decode { method: name, message: e.to_string() })?;
    decode_blob_chunk(namespace, params, chunk)
}

fn decode_blob_chunk(namespace: &str, params: &BlobGet, chunk: BlobChunk) -> Result<Vec<u8>, ClientError> {
    let method = Method::BlobGet.qualified(namespace);
    chunk.check().map_err(|limit| ClientError::Limit { method: method.clone(), limit })?;
    if chunk.hash != params.hash || chunk.offset != params.offset || chunk.len > params.len {
        return Err(ClientError::Limit { method, limit: Limit::BadChunkData });
    }
    chunk.bytes().map_err(|limit| ClientError::Limit { method, limit })
}
