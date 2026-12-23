import type { AppSnapshot, VmState } from './types';

const EMPTY_INSTANCE_STATES: Record<string, VmState> = {};

/**
 * Structural equality for plain JSON-like data (objects, arrays, primitives).
 * IPC payloads are serde-serialized JSON, so this covers every snapshot field.
 */
export function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) {
    return false;
  }
  if (Array.isArray(a)) {
    if (!Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepEqual(a[i], b[i])) return false;
    }
    return true;
  }
  if (Array.isArray(b)) return false;
  const ao = a as Record<string, unknown>;
  const bo = b as Record<string, unknown>;
  const aKeys = Object.keys(ao);
  const bKeys = Object.keys(bo);
  if (aKeys.length !== bKeys.length) return false;
  for (const key of aKeys) {
    if (!Object.prototype.hasOwnProperty.call(bo, key)) return false;
    if (!deepEqual(ao[key], bo[key])) return false;
  }
  return true;
}

/** Keep the previous reference when the value is structurally unchanged. */
function keep<T>(prev: T, next: T): T {
  return deepEqual(prev, next) ? prev : next;
}

/**
 * Structural sharing between consecutive snapshots: unchanged sub-trees keep their
 * previous object identity, and a fully unchanged snapshot returns `prev` itself so
 * React bails out of the state update entirely (no re-render of the app tree).
 */
export function reconcileSnapshot(prev: AppSnapshot | null, next: AppSnapshot): AppSnapshot {
  if (!prev) return next;
  if (
    typeof prev.seq === 'number' &&
    typeof next.seq === 'number' &&
    next.seq <= prev.seq
  ) {
    return prev;
  }
  const config = keep(prev.config, next.config);
  const runtime = keep(prev.runtime, next.runtime);
  const health = keep(prev.health, next.health);
  const host = keep(prev.host ?? null, next.host ?? null);
  const install_drive = keep(prev.install_drive ?? null, next.install_drive ?? null);
  const balloon = keep(prev.balloon ?? null, next.balloon ?? null);
  const instance_states = keep(
    prev.instance_states ?? EMPTY_INSTANCE_STATES,
    next.instance_states ?? EMPTY_INSTANCE_STATES
  );
  const push_active = next.push_active ?? false;
  const prevPushActive = prev.push_active ?? false;
  if (
    config === prev.config &&
    runtime === prev.runtime &&
    health === prev.health &&
    host === (prev.host ?? null) &&
    install_drive === (prev.install_drive ?? null) &&
    balloon === (prev.balloon ?? null) &&
    instance_states === (prev.instance_states ?? EMPTY_INSTANCE_STATES) &&
    push_active === prevPushActive
  ) {
    return prev;
  }
  return {
    config,
    runtime,
    health,
    host,
    install_drive,
    balloon,
    instance_states,
    push_active,
    seq: next.seq,
  };
}
