import { endpoint } from '@core/api/endpoint'

export const assistantEndpoints = {
  getAgents: endpoint('GET /api/assistant/agents'),
  getSessions: endpoint('GET /api/assistant/sessions'),
  createSession: endpoint('POST /api/assistant/sessions'),
  getProposals: endpoint('GET /api/assistant/proposals'),
  applyProposal: endpoint('POST /api/assistant/proposals/:id/apply'),
  rejectProposal: endpoint('POST /api/assistant/proposals/:id/reject'),
}
