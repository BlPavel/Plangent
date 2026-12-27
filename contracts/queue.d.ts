import type { Agent, CodeReviewAutoFixConfig, ErrandReviewAgent } from './index';
import type { MultitaskBranchChoice } from './multitasks';
export type OrchestratorSessionStatus = 'queued' | 'reviewing' | 'ready_for_execution' | 'running' | 'orchestrating' | 'waiting_for_developer' | 'complete' | 'failed' | 'stopped';
export type QueueSessionMode = 'execute' | 'review_first';
export type ExecutionPolicy = 'allow-all' | 'allow-edits' | 'ask';
export interface QueueOrchestratorConfig {
    enabled: boolean;
    agentId?: string;
    /** Omitted inherits the project orchestrator setting; an explicit empty string selects the agent's own default. */
    model?: string;
    /** Omitted inherits the project orchestrator setting; an explicit empty string selects the agent's own default. */
    reasoningEffort?: string;
}
export type DeviationSource = 'orchestrator' | 'executor';
export type DeviationStatus = 'open' | 'acknowledged' | 'superseded' | 'disputed';
export type DeviationDecider = 'orchestrator' | 'executor' | 'developer';
export type DeviationResolver = DeviationDecider | 'plan';
export type DeviationFixState = 'requested' | 'assigned' | 'fixed' | 'needs_human';
export interface DeviationMessage {
    id: string;
    deviationId: string;
    author: 'developer';
    text: string;
    createdAt: string;
}
export interface TaskDeviation {
    id: string;
    taskId: string;
    /** Репозиторий группы, к которому относится отклонение (для L2-стыка может быть не задан). */
    projectId?: string;
    stepIds: string[];
    planVersion: number | null;
    source: DeviationSource;
    stepSessionId?: string;
    orchestratorSessionId?: string;
    summary: string;
    reason: string;
    status: DeviationStatus;
    /** Who allowed the deviation. */
    decidedBy?: DeviationDecider;
    /** The deviation was allowed by the developer's explicit decision. */
    humanDecision?: boolean;
    /** Why the deviation was superseded or what happened with the requested fix. */
    resolution?: string;
    resolvedBy?: DeviationResolver;
    resolvedSessionId?: string;
    supersededById?: string;
    /** The developer's «Не согласен» request: what to redo. */
    disputeComment?: string;
    /** Progress of a developer-requested fix while the queue is active. */
    fixState?: DeviationFixState;
    /** Developer notes attached to the deviation card. */
    messages?: DeviationMessage[];
    createdAt: string;
    updatedAt: string;
}
export interface OrchestratorQueueSession {
    id: string;
    /** ID репозитория группы для сессии мультизадачи. */
    projectId?: string;
    kind?: 'steps' | 'review' | 'review_fix';
    points?: string[]; // point ids (pN), absent for review
    skillId?: string;
    reviewContext?: string;
    reviewId?: string;
    remarks?: number;
    reviewIteration?: number;
    reviewItemIds?: string[];
    agentId: string;
    queueMode: QueueSessionMode;
    permissionPolicy: ExecutionPolicy;
    status: OrchestratorSessionStatus;
    reason?: string;
    // Per-run override of the agent's configured model/reasoning_effort
    // (see Agent.model / Agent.reasoning_effort) — leave unset to use the agent's default.
    model?: string;
    reasoningEffort?: string;
    sessionId?: string;
    mode?: 'acp';
    /** Число завершённых вмешательств оркестратора в текущем прогоне. */
    orchestratorAttempts?: number;
}
export interface QueueStage {
    id: string;
    sessions: OrchestratorQueueSession[];
    // Pause the queue once this stage is done, so the developer can review before the next one.
    pauseAfter: boolean;
    reviewAutoFix?: CodeReviewAutoFixConfig;
}
export interface QueueRun {
    id: string;
    finishedAt: string;
    stages: QueueStage[];
    /** Чат оркестратора, использовавшийся в этом прогоне (если пробуждался). */
    orchestratorSessionId?: string;
}
export type QueueStatus = 'idle' | 'running' | 'paused' | 'stopped' | 'finished' | 'failed';
export interface TaskQueue {
    taskId: string;
    projectId: string;
    status: QueueStatus;
    stages: QueueStage[];
    // Index of the stage being executed (running/paused only).
    stageIndex: number;
    // "Pause after the current stage" requested while running.
    pauseRequested: boolean;
    reason?: string;
    // Earlier runs, newest first (see archiveFinished).
    history?: QueueRun[];
    /** Переопределение настроек оркестратора для данной очереди; если не задано — из проекта. */
    orchestrator?: QueueOrchestratorConfig;
    /** ID активного чата оркестратора текущего прогона (создаётся лениво при первом инциденте). */
    orchestratorSessionId?: string;
    updatedAt: string;
}
// HTTP endpoint map: full mounted paths, including the /api prefix.
import type * as C from "./index";
import type { Endpoint, JsonValue } from "./endpoint";
export type OrchestratorGETBlockedResponse = ({
    "projectId": string;
    "taskId": string;
    "taskKey": string;
    "reason": string;
})[];
export type OrchestratorGETActiveResponse = ({
    "projectId": string;
    "taskId": string;
    "taskKey": string;
})[];
export type OrchestratorPUTQueueBody = {
    "orchestrator"?: QueueOrchestratorConfig;
    "stages": ({
        "id"?: string;
        "pauseAfter"?: false | true;
        "reviewAutoFix"?: CodeReviewAutoFixConfig;
        "sessions": ({
            "id"?: string;
            "projectId"?: string;
            "kind"?: "review" | "review_fix" | "steps";
            "points"?: (string)[];
            "skillId"?: string;
            "reviewId"?: string;
            "remarks"?: number;
            "reviewIteration"?: number;
            "reviewItemIds"?: (string)[];
            "agentId": string;
            "queueMode"?: "execute" | "review_first";
            "permissionPolicy"?: "ask" | "allow-edits" | "allow-all";
            "status"?: "running" | "failed" | "complete" | "stopped" | "reviewing" | "queued" | "ready_for_execution" | "waiting_for_developer" | "orchestrating";
            "reason"?: string;
            "model"?: string;
            "reasoningEffort"?: string;
            "sessionId"?: string;
            "mode"?: "acp";
        })[];
    })[];
};
export type OrchestratorPOSTQueuePauseBody = {
    on?: boolean;
};
export type QueueStartBody = {
    base_branch?: string;
    branch_name?: string;
    branch?: string;
    place?: 'new' | 'existing' | 'main';
    auto_review?: boolean;
    review_agent?: ErrandReviewAgent;
    orchestrator?: QueueOrchestratorConfig;
    /** Выбор/переопределение веток по каждому репозиторию очереди перед стартом мультизадачи. */
    repo_branches?: MultitaskBranchChoice[];
};
export type OrchestratorPOSTDeviationsAcknowledgeStaleBody = {
    "beforePlanVersion"?: number;
};
export type OrchestratorPOSTDeviationsAcknowledgeStaleResponse = {
    "updated": number;
};
export type OrchestratorPOSTDeviationsDisputeBody = {
    "comment"?: string;
};
export type OrchestratorPOSTDeviationsMessagesBody = {
    "text": string;
};
export interface QueueEndpoints {
    "GET /api/queues/blocked": Endpoint<"GET /api/queues/blocked", never, OrchestratorGETBlockedResponse, Record<string, never>, "json", never>;
    "GET /api/queues/active": Endpoint<"GET /api/queues/active", never, OrchestratorGETActiveResponse, Record<string, never>, "json", never>;
    "GET /api/projects/:projectId/tasks/:taskId/queue": Endpoint<"GET /api/projects/:projectId/tasks/:taskId/queue", never, C.TaskQueue, Record<string, never>, "json", never>;
    "PUT /api/projects/:projectId/tasks/:taskId/queue": Endpoint<"PUT /api/projects/:projectId/tasks/:taskId/queue", OrchestratorPUTQueueBody, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/start": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/start", QueueStartBody, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/clear-history": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/clear-history", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/stop": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/stop", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/pause": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/pause", OrchestratorPOSTQueuePauseBody, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/resume": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/resume", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/complete": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/complete", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/execute": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/execute", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/skip": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/skip", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/restart": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/restart", never, C.TaskQueue, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/orchestrate": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/sessions/:sessionId/orchestrate", never, C.TaskQueue, Record<string, never>, "json", never>;
    "GET /api/projects/:projectId/tasks/:taskId/deviations": Endpoint<"GET /api/projects/:projectId/tasks/:taskId/deviations", never, C.TaskDeviation[], {
        "status"?: DeviationStatus;
    }, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/acknowledge": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/acknowledge", never, C.TaskDeviation, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/dispute": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/dispute", OrchestratorPOSTDeviationsDisputeBody, C.TaskDeviation, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/messages": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/deviations/:deviationId/messages", OrchestratorPOSTDeviationsMessagesBody, C.TaskDeviation, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/queue/orchestrator-chat": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/queue/orchestrator-chat", never, { "sessionId": string }, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/deviations/acknowledge-stale": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/deviations/acknowledge-stale", OrchestratorPOSTDeviationsAcknowledgeStaleBody, OrchestratorPOSTDeviationsAcknowledgeStaleResponse, Record<string, never>, "json", never>;
    "POST /api/projects/:projectId/tasks/:taskId/done": Endpoint<"POST /api/projects/:projectId/tasks/:taskId/done", never, null | C.Task, Record<string, never>, "json", never>;
}
