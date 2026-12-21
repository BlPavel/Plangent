//! Facade over instruction layout synchronization and workspace overlays.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::models::{
    AgentInstructionsResult, AgentLayoutDescriptor, FileBackupEntry, GitExcludeUpdater,
    InstructionExportItem, ProjectExcludeTarget,
};
use crate::{syncer, workspace_snapshot};

pub struct AgentInstructions {
    git_excludes: Arc<dyn GitExcludeUpdater>,
}

impl AgentInstructions {
    pub fn new(git_excludes: Arc<dyn GitExcludeUpdater>) -> Self {
        Self { git_excludes }
    }

    /// Синхронизирует один или несколько элементов на диск без изменения `.git/info/exclude`.
    /// Возвращает снимок исходных файлов для отката при сбое внешней транзакции.
    pub fn sync_items_files(
        &self,
        items: &[InstructionExportItem],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
        syncer::sync_items_files(items, active_agents)
    }

    /// Удаляет файлы элемента на диске и возвращает снимок для отката.
    pub fn unsync_item_files(
        &self,
        item: &InstructionExportItem,
        active_agents: &[AgentLayoutDescriptor],
        only_roots: Option<&[PathBuf]>,
    ) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
        syncer::unsync_item_files(item, active_agents, only_roots)
    }

    /// Восстанавливает файлы из журнала отката (в обратном порядке).
    pub fn rollback_files(&self, entries: &[FileBackupEntry]) -> AgentInstructionsResult<()> {
        syncer::rollback_files(entries)
    }

    /// Полная синхронизация: запись ожидаемых файлов, очистка осиротевших `plangent-*`
    /// (включая раскладки неактивных и soft-deleted агентов) и обновление `.git/info/exclude`.
    pub async fn sync_all(
        &self,
        items: &[InstructionExportItem],
        all_agents: &[AgentLayoutDescriptor],
        projects: &[ProjectExcludeTarget],
    ) -> AgentInstructionsResult<()> {
        syncer::sync_all(self.git_excludes.as_ref(), items, all_agents, projects).await
    }

    /// Обновляет `.git/info/exclude` для указанных проектов по активным раскладкам.
    pub async fn sync_excludes(
        &self,
        projects: &[ProjectExcludeTarget],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<()> {
        syncer::sync_excludes(self.git_excludes.as_ref(), projects, active_agents).await
    }

    /// Материализует проектные инструкции в новом worktree (без изменения `global` и `.git/info/exclude`).
    pub fn sync_workspace(
        &self,
        root: &Path,
        items: &[InstructionExportItem],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
        syncer::sync_workspace(root, items, active_agents)
    }

    /// Удаляет все `plangent-*` файлы одной раскладки из проектных корней и глобальной папки.
    pub fn remove_agent_files(
        &self,
        agent: &AgentLayoutDescriptor,
        project_roots: &[PathBuf],
    ) -> AgentInstructionsResult<()> {
        syncer::remove_agent_files(agent, project_roots)
    }

    /// Временно накладывает инструкции в worktree: сохраняет исходный снимок путей из `LayoutProfile`
    /// в `<root>.instructions.json`, копирует локальные инструкции проекта и применяет `sync_workspace`.
    /// Возвращает `true`, если установленный набор отличается от предыдущего.
    pub fn prepare_workspace_overlay(
        &self,
        project_repo_path: &Path,
        worktree_root: &Path,
        items: &[InstructionExportItem],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<bool> {
        workspace_snapshot::prepare_workspace_overlay(
            project_repo_path,
            worktree_root,
            items,
            active_agents,
        )
    }

    /// Откатывает временные инструкции в worktree по манифесту `<root>.instructions.json`.
    /// Возвращает `Conflict`, если установленные файлы были изменены вне Plangent.
    pub fn restore_workspace_overlay(&self, worktree_root: &Path) -> AgentInstructionsResult<()> {
        workspace_snapshot::restore_workspace_overlay(worktree_root)
    }
}
