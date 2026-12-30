//! Facade over instruction layout synchronization and workspace overlays.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use plangent_git::Git;

use crate::models::{
    AgentInstructionsResult, AgentLayoutDescriptor, FileBackupEntry, InstructionExportItem,
    ProjectExcludeTarget,
};
use crate::{syncer, workspace_snapshot};

pub struct AgentInstructions {
    git: Git,
}

impl AgentInstructions {
    pub fn new(git: Git) -> Self {
        Self { git }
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
        self.unsync_item_files_with_backups(item, active_agents, only_roots)
    }

    /// Удаляет файлы элемента на диске и возвращает резервные копии всех
    /// удаляемых и редактируемых файлов для общего журнала отката транзакции.
    pub fn unsync_item_files_with_backups(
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
        syncer::sync_all(&self.git, items, all_agents, projects).await
    }

    /// Writes expected files and cleans orphaned entries without touching Git excludes.
    pub fn sync_all_files(
        &self,
        items: &[InstructionExportItem],
        all_agents: &[AgentLayoutDescriptor],
        projects: &[ProjectExcludeTarget],
    ) -> AgentInstructionsResult<()> {
        syncer::sync_all_files(items, all_agents, projects)
    }

    /// Expected main-file section slugs per target file for active agents.
    pub fn main_sections_by_path(
        &self,
        items: &[InstructionExportItem],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<HashMap<PathBuf, HashSet<String>>> {
        syncer::main_sections_by_path(items, active_agents)
    }

    /// Обновляет `.git/info/exclude` для указанных проектов по активным раскладкам.
    pub async fn sync_excludes(
        &self,
        projects: &[ProjectExcludeTarget],
        active_agents: &[AgentLayoutDescriptor],
    ) -> AgentInstructionsResult<()> {
        syncer::sync_excludes(&self.git, projects, active_agents).await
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

    /// Removes all `plangent-*` files of one layout from project roots and
    /// global folders, preserving sections still expected by other active layouts.
    pub fn remove_agent_files(
        &self,
        agent: &AgentLayoutDescriptor,
        project_roots: &[PathBuf],
    ) -> AgentInstructionsResult<()> {
        syncer::remove_agent_files(agent, project_roots)
    }

    /// Removes one agent layout while keeping main-file sections listed in
    /// `keep_main_sections` (sections of other active layouts).
    pub fn remove_agent_files_keeping(
        &self,
        agent: &AgentLayoutDescriptor,
        project_roots: &[PathBuf],
        keep_main_sections: &HashMap<PathBuf, HashSet<String>>,
    ) -> AgentInstructionsResult<()> {
        syncer::remove_agent_files_keeping(agent, project_roots, keep_main_sections)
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
