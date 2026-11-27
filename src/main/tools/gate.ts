import { randomUUID } from 'node:crypto';
import type { ApprovalDecision, ApprovalRequest } from '../../shared/types';

interface PendingApproval {
  request: ApprovalRequest;
  resolve: (decision: ApprovalDecision) => void;
}

export class PermissionGate {
  private readonly pending = new Map<string, PendingApproval>();
  private readonly onRequest: (req: ApprovalRequest) => void;

  constructor(onRequest: (req: ApprovalRequest) => void) {
    this.onRequest = onRequest;
  }

  requestApproval(req: Omit<ApprovalRequest, 'id'>): Promise<ApprovalDecision> {
    const id = randomUUID();
    const fullRequest: ApprovalRequest = { ...req, id };

    return new Promise<ApprovalDecision>((resolve) => {
      this.pending.set(id, { request: fullRequest, resolve });
      this.onRequest(fullRequest);
    });
  }

  resolveApproval(decision: ApprovalDecision): boolean {
    const entry = this.pending.get(decision.id);
    if (!entry) return false;
    this.pending.delete(decision.id);
    entry.resolve(decision);
    return true;
  }

  cancelAll(reason = 'Cancelled by user'): void {
    for (const [id, entry] of this.pending.entries()) {
      this.pending.delete(id);
      entry.resolve({ id, approved: false, reason });
    }
  }

  hasPending(): boolean {
    return this.pending.size > 0;
  }
}
