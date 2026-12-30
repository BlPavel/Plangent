//! Bridge from the `plangent-agents` runtime callbacks into `ChatService`.

use std::sync::Weak;

use plangent_agents::models::{
    AgentSessionRecord, AgentsError, AgentsResult, FollowUpDirective, FollowUpQuery,
    FsAuthDecision, FsAuthRequest, PermissionAuthRequest, PermissionAuthResponse,
    SessionEventRecord, TurnLaunchContext, TurnSignal,
};
use plangent_agents::repositories::SessionHostCallbacks;

use crate::api::{ChatService, Inner};

/// `SessionHostCallbacks` implementation backed by the chat service.
pub(crate) struct AgentBridge {
    inner: Weak<Inner>,
}

impl AgentBridge {
    pub(crate) fn new(inner: Weak<Inner>) -> Self {
        Self { inner }
    }

    fn service(&self) -> Option<ChatService> {
        self.inner.upgrade().map(|inner| ChatService { inner })
    }
}

#[async_trait::async_trait]
impl SessionHostCallbacks for AgentBridge {
    fn on_session_event(&self, session_id: &str, event: &SessionEventRecord) {
        if let Some(service) = self.service() {
            service.handle_session_event(session_id, event);
        }
    }

    fn on_session_updated(&self, session: &AgentSessionRecord) {
        if let Some(service) = self.service() {
            service.handle_session_updated(session);
        }
    }

    fn on_turn_signal(&self, session_id: &str, signal: TurnSignal) {
        let Some(service) = self.service() else {
            return;
        };
        match signal {
            TurnSignal::TurnStart { .. } => {
                if let Err(error) = service.handle_turn_start(session_id, signal) {
                    service.handle_error_state_signal(session_id, &error.to_string());
                }
            }
            TurnSignal::TurnEnd => service.handle_turn_end_signal(session_id),
            TurnSignal::ErrorState { reason } => {
                service.handle_error_state_signal(session_id, &reason);
            }
        }
    }

    fn on_stream_delta(&self, session_id: &str, kind: &str, text: &str) {
        if let Some(service) = self.service() {
            service.handle_stream_delta(session_id, kind, text);
        }
    }

    fn on_queue_changed(&self, session_id: &str) {
        if let Some(service) = self.service() {
            service.handle_queue_changed(session_id);
        }
    }

    async fn prepare_queued_prompt(
        &self,
        session_id: &str,
        content: &str,
    ) -> AgentsResult<Option<TurnLaunchContext>> {
        let Some(service) = self.service() else {
            return Err(AgentsError::internal("Chat service is not available"));
        };
        let launch = service
            .prepare_queued_prompt(session_id, content)
            .await
            .map_err(ChatService::chat_error_to_agents)?;
        Ok(Some(launch))
    }

    async fn authorize_permission(
        &self,
        session_id: &str,
        request: PermissionAuthRequest,
    ) -> AgentsResult<PermissionAuthResponse> {
        let Some(service) = self.service() else {
            return Err(AgentsError::internal("Chat service is not available"));
        };
        service
            .authorize_permission_request(session_id, request)
            .await
            .map_err(ChatService::chat_error_to_agents)
    }

    async fn authorize_fs(
        &self,
        session_id: &str,
        request: FsAuthRequest,
    ) -> AgentsResult<FsAuthDecision> {
        let Some(service) = self.service() else {
            return Err(AgentsError::internal("Chat service is not available"));
        };
        service
            .authorize_fs_request(session_id, request)
            .await
            .map_err(ChatService::chat_error_to_agents)
    }

    async fn follow_up(
        &self,
        session_id: &str,
        query: FollowUpQuery,
    ) -> AgentsResult<FollowUpDirective> {
        let Some(service) = self.service() else {
            return Ok(FollowUpDirective::None);
        };
        let Ok(session) = service.inner.agents.get_session(session_id) else {
            return Ok(FollowUpDirective::None);
        };
        let Ok(context) = service.inner.context_for_session(&session) else {
            return Ok(FollowUpDirective::None);
        };
        let Ok(profile) = context.profile(&session) else {
            return Ok(FollowUpDirective::None);
        };
        Ok(service.handle_follow_up_query(session_id, &profile, &query, &session.status))
    }
}
