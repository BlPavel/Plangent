import type { DiscoveredCommand } from '@contracts';

export type { DiscoveredCommand };

/** One project directory scanned for launch-command manifests. */
export interface DirectoryContext {
  root: string;
  /** Absolute directory path. */
  dir: string;
  /** Relative POSIX path from the root; empty for the root itself. */
  rel: string;
  files: Set<string>;
  dirs: Set<string>;
}

/** A provider result before the orchestrator assigns its id, label and relative cwd. */
export interface CommandDraft {
  /** Stable provider-local key (script, task or target name). */
  key: string;
  /** Provider id, shown as the command source. */
  provider: string;
  name: string;
  command: string;
  description?: string;
  /** Relative cwd override; defaults to the scanned directory. */
  cwd?: string;
}
