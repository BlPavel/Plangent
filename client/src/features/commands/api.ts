import { endpoint } from '@core/api/endpoint'

export const commandEndpoints = {
  projectCommands: endpoint('GET /api/projects/:projectId/commands'),
}
