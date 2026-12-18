<template>
  <LibrarianPanel
    :project-id="projectId" :library-scope="libraryScope" section="restrictions"
    :default-agent-id="defaultAgentId" :request="request" @close="$emit('close')"
  >
    <template #restriction="{ event, discuss }">
      <RestrictionProposalCard
        v-if="event.payload.restrictionProposal"
        :key="event.seq" :proposal="event.payload.restrictionProposal" :session-id="event.session_id" :seq="event.seq"
        @applied="$emit('applied')" @discuss="discuss"
      />
    </template>
  </LibrarianPanel>
</template>

<script setup lang="ts">
import type { LibraryScope } from '@contracts'
import { LibrarianPanel } from '@features/library'
import RestrictionProposalCard from './RestrictionProposalCard.vue'

defineProps<{ projectId: string; libraryScope?: LibraryScope; defaultAgentId?: string | null; request?: { text: string; at: number } | null }>()
defineEmits<{ close: []; applied: [] }>()
</script>
