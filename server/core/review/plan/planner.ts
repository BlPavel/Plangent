import { DomainError } from '../../../models/domain-error';
import type { PlanRemark } from '../../../models/plan-review';

/** Lifecycle helpers for the later planner transport. Call only after successful delivery. */
export function markSent(remark: PlanRemark): PlanRemark {
  if (remark.closed || remark.status !== 'accepted') throw new DomainError('Remark is not ready to send', 409);
  return { ...remark, sent_status: remark.status, status: 'sent' };
}
export function markAnswered(remark: PlanRemark, text = ''): PlanRemark {
  if (!['sent', 'applied', 'answered'].includes(remark.status)) throw new DomainError('Remark was not sent', 409);
  // A planner reply asking to discuss (disagree/questions/options/answer) moves the card to `answered`
  // even when the planner already saved the plan/document for other cards in the batch.
  // A late reply never reopens a card the developer explicitly closed.
  return remark.sent_status === 'discussing' || /^(disagree|questions|options|answer): /.test(text)
    ? { ...remark, status: 'answered', applied_version: null }
    : remark;
}
