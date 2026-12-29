import { endpoint } from '@core/api/endpoint'

export const feedbackEndpoints = {
  getFeedbackDashboard: endpoint('GET /api/feedback/dashboard'),
  getFeedbackCards: endpoint('GET /api/feedback/cards'),
  postFeedbackRuns: endpoint('POST /api/feedback/runs'),
  getFeedbackRuns: endpoint('GET /api/feedback/runs'),
  postFeedbackRunsByRunIdCancel: endpoint('POST /api/feedback/runs/:runId/cancel'),
  putFeedbackCyclesByCycleIdPassport: endpoint('PUT /api/feedback/cycles/:cycleId/passport'),
  postFeedbackCyclesByCycleIdClose: endpoint('POST /api/feedback/cycles/:cycleId/close'),
  getFeedbackSettings: endpoint('GET /api/feedback/settings'),
  putFeedbackSettings: endpoint('PUT /api/feedback/settings'),
}
