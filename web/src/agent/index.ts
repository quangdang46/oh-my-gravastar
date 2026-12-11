/**
 * `web/src/agent/` — the agent-first layer (docs/archive/AGENT-ARCHITECTURE.md,
 * bead oh-my-gravastar-ak2). Library only: nothing here is wired into
 * pages yet.
 *
 * Pipeline: device-context → planner → validator → executor, where the
 * executor funnels every write through `safety/transaction.ts` — agents
 * never call HID writes directly.
 *
 *   action-schema.ts   op vocabulary v1 + validateOp/validatePlan
 *   device-context.ts  buildDeviceContext() — "Explain my keyboard" data
 *   planner.ts         planFromOps() — ordering, policy class, diffs
 *   validator.ts       validatePlanAgainstContext() — capability/policy/
 *                      conflict/interaction/storage/friction gates
 *   dry-run.ts         buildDryRunReport() — predicted writes per op
 *   executor.ts        executePlan() — dry-run + transaction execution
 */

export * from './action-schema.ts';
export * from './device-context.ts';
export * from './planner.ts';
export * from './validator.ts';
export * from './dry-run.ts';
export * from './executor.ts';
export * from './simulator.ts';
export * from './intent.ts';
