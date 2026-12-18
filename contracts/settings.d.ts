export interface Setting {
    key: string;
    value: JsonValue;
    updated_at?: string;
}
/** Credentials are write-only; GET never returns the password. */
export interface AgentProxySettings {
    url: string;
    username: string;
    hasPassword: boolean;
    /** Optional PEM certificate authorities for the HTTPS proxy connection. */
    ca?: string;
}
export interface AgentProxyInput {
    url: string;
    username?: string;
    /** Omit to keep the saved password; an empty string removes it. */
    password?: string;
    ca?: string;
}
export interface AgentProxyCheck {
    ok: boolean;
    results: { host: string; ok: boolean; error?: string }[];
}
export type RestrictionScope = "global" | "group" | "project";
export type RestrictionKind = "command" | "read_file" | "write_file";
export type RestrictionMatchMode = "glob" | "substring" | "regex";
export type RestrictionAction = "ask" | "deny";
export interface RestrictionRuleRecord {
    id: string;
    scope: RestrictionScope;
    target_id: string | null;
    excluded: string[];
    detached_from: string | null;
    kind: RestrictionKind;
    pattern: string;
    match_mode: RestrictionMatchMode;
    action: RestrictionAction;
    enabled: boolean;
    title: string;
    description: string;
    created_at: string;
    updated_at: string;
}
export interface ResolvedRestrictionRule {
    rule: RestrictionRuleRecord;
    origin: RestrictionScope;
}
export interface RestrictionRuleInput {
    scope: RestrictionScope;
    target_id: string | null;
    kind: RestrictionKind;
    pattern: string;
    match_mode: RestrictionMatchMode;
    action: RestrictionAction;
    enabled: boolean;
    title: string;
    description: string;
}
export type RestrictionDraft = Omit<RestrictionRuleInput, 'scope' | 'target_id' | 'enabled'>;
export interface RestrictionProposal {
    rule: RestrictionDraft;
    scope: RestrictionScope;
    targetId: string | null;
    targetName: string | null;
    explanation: string;
}
export type RestrictionProposalDecision = { action: 'apply'; rule: RestrictionDraft } | { action: 'reject' };
export interface RestrictionProposalResolution {
    proposalSeq: number;
    status: 'applied' | 'rejected';
    ruleId?: string;
}
export interface RestrictionRuleOverrides {
    kind?: RestrictionKind;
    pattern?: string;
    match_mode?: RestrictionMatchMode;
    action?: RestrictionAction;
    enabled?: boolean;
    title?: string;
    description?: string;
}
// HTTP endpoint map: full mounted paths, including the /api prefix.
import type * as C from "./index";
import type { Endpoint, JsonValue } from "./endpoint";
export type SettingsGETKeyResponse = {
    "value": string;
    "updated_at": null | string;
    /** Server-calculated automatic limit, returned for command_slots. */
    "autoLimit"?: number;
};
export type SettingsPUTKeyResponse = {
    "ok": boolean;
};
export type SettingsPUTKeyBody = {
    "value"?: string;
};
export type ServerGETApiHealthResponse = {
    "ok": boolean;
    "version": string;
};
export interface SettingsEndpoints {
    "GET /api/settings/agent-proxy": Endpoint<"GET /api/settings/agent-proxy", never, AgentProxySettings, Record<string, never>, "json", never>;
    "PUT /api/settings/agent-proxy": Endpoint<"PUT /api/settings/agent-proxy", AgentProxyInput, AgentProxySettings, Record<string, never>, "json", never>;
    "POST /api/settings/agent-proxy/check": Endpoint<"POST /api/settings/agent-proxy/check", never, AgentProxyCheck, Record<string, never>, "json", never>;
    "GET /api/settings/restrictions": Endpoint<"GET /api/settings/restrictions", never, ResolvedRestrictionRule[], { scope: RestrictionScope; targetId?: string }, "json", never>;
    "POST /api/settings/restrictions": Endpoint<"POST /api/settings/restrictions", RestrictionRuleInput, RestrictionRuleRecord, Record<string, never>, "json", never>;
    "POST /api/settings/restrictions/proposals/:sessionId/:seq": Endpoint<"POST /api/settings/restrictions/proposals/:sessionId/:seq", RestrictionProposalDecision, RestrictionProposalResolution, Record<string, never>, "json", never>;
    "PUT /api/settings/restrictions/:id": Endpoint<"PUT /api/settings/restrictions/:id", RestrictionRuleInput, RestrictionRuleRecord, Record<string, never>, "json", never>;
    "DELETE /api/settings/restrictions/:id": Endpoint<"DELETE /api/settings/restrictions/:id", never, { ok: true }, Record<string, never>, "json", never>;
    "POST /api/settings/restrictions/:id/exclude": Endpoint<"POST /api/settings/restrictions/:id/exclude", { projectId: string; excluded: boolean }, RestrictionRuleRecord, Record<string, never>, "json", never>;
    "POST /api/settings/restrictions/:id/detach": Endpoint<"POST /api/settings/restrictions/:id/detach", { projectId: string; overrides?: RestrictionRuleOverrides }, RestrictionRuleRecord, Record<string, never>, "json", never>;
    "GET /api/settings/:key": Endpoint<"GET /api/settings/:key", never, SettingsGETKeyResponse, Record<string, never>, "json", never>;
    "PUT /api/settings/:key": Endpoint<"PUT /api/settings/:key", SettingsPUTKeyBody, SettingsPUTKeyResponse, Record<string, never>, "json", never>;
    "GET /api/health": Endpoint<"GET /api/health", never, ServerGETApiHealthResponse, Record<string, never>, "json", never>;
    "GET *": Endpoint<"GET *", never, void, Record<string, never>, "file", never>;
}
