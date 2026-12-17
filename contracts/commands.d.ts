/** A command discovered in the project files (package scripts, mise tasks, build manifests, …). */
export interface DiscoveredCommand {
    id: string;
    name: string;
    command: string;
    source: string;
    /** Working directory relative to the project root / workspace; omitted for the root itself. */
    cwd?: string;
    description?: string;
}
// HTTP endpoint map: full mounted paths, including the /api prefix.
import type { Endpoint } from "./endpoint";
export type CommandsGETResponse = DiscoveredCommand[];
export type CommandsGETQuery = {
    /** Workspace id; omitted or empty — the project's main folder. */
    "workspace"?: string;
};
export interface CommandsEndpoints {
    "GET /api/projects/:projectId/commands": Endpoint<"GET /api/projects/:projectId/commands", never, CommandsGETResponse, CommandsGETQuery, "json", never>;
}
