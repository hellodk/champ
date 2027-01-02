//! 10 self-contained multi-file TypeScript benchmark tasks (4 bug fixes, 3 refactors, 3 features).
//!
//! Uses erasable TypeScript syntax (`import type`, explicit `.ts` ESM imports, interfaces/types)
//! so Node 22+ executes real functional verification with zero npm installs.

use super::types::{
    EvalTask, Language, RuntimeGrader, StructuralCheck, TaskCategory, WorkspaceFile,
};

const PKG_JSON: WorkspaceFile = WorkspaceFile {
    path: "package.json",
    content: "{\n  \"name\": \"eval-ts-task\",\n  \"type\": \"module\"\n}\n",
};

pub const TYPESCRIPT_TASKS: &[EvalTask] = &[
    // 1. Bug Fix: Cursor Pagination Off-By-One
    EvalTask {
        id: "ts_01_bug_pagination_cursor",
        title: "Fix off-by-one cursor boundary and hasMore flag in paginator",
        language: Language::TypeScript,
        category: TaskCategory::BugFix,
        prompt: "Fix cursor pagination across src/cursor.ts and src/paginate.ts. \
                 Next-page cursors must not duplicate the last item of the previous page, \
                 and `hasMore` must be false when the final item lands on an exact page boundary \
                 (with `nextCursor: null`).",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/types.ts",
                content: "export interface Page<T> {\n  items: T[];\n  nextCursor: string | null;\n  hasMore: boolean;\n}\n",
            },
            WorkspaceFile {
                path: "src/cursor.ts",
                content: "export function encodeCursor(offset: number): string {\n  return `off:${offset}`;\n}\n\nexport function decodeCursor(cursor?: string | null): number {\n  if (!cursor) return 0;\n  const raw = cursor.replace(/^off:/, '');\n  const parsed = Number.parseInt(raw, 10);\n  // BUG: subtracts 1 causing duplicate overlap\n  return Number.isNaN(parsed) || parsed <= 0 ? 0 : parsed - 1;\n}\n",
            },
            WorkspaceFile {
                path: "src/paginate.ts",
                content: "import type { Page } from './types.ts';\nimport { decodeCursor, encodeCursor } from './cursor.ts';\n\nexport function paginate<T>(all: readonly T[], limit: number, cursor?: string | null): Page<T> {\n  const start = decodeCursor(cursor);\n  const items = all.slice(start, start + limit);\n  const nextOffset = start + items.length;\n  // BUG: uses >= instead of < so exact boundary reports hasMore=true\n  const hasMore = nextOffset <= all.length && items.length === limit;\n  return {\n    items,\n    hasMore,\n    nextCursor: hasMore ? encodeCursor(nextOffset) : null,\n  };\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/cursor.ts",
                content: "export function encodeCursor(offset: number): string {\n  return `off:${offset}`;\n}\n\nexport function decodeCursor(cursor?: string | null): number {\n  if (!cursor) return 0;\n  const raw = cursor.replace(/^off:/, '');\n  const parsed = Number.parseInt(raw, 10);\n  return Number.isNaN(parsed) || parsed < 0 ? 0 : parsed;\n}\n",
            },
            WorkspaceFile {
                path: "src/paginate.ts",
                content: "import type { Page } from './types.ts';\nimport { decodeCursor, encodeCursor } from './cursor.ts';\n\nexport function paginate<T>(all: readonly T[], limit: number, cursor?: string | null): Page<T> {\n  const safeLimit = Math.max(1, limit);\n  const start = decodeCursor(cursor);\n  const items = all.slice(start, start + safeLimit);\n  const nextOffset = start + items.length;\n  const hasMore = nextOffset < all.length;\n  return {\n    items,\n    hasMore,\n    nextCursor: hasMore ? encodeCursor(nextOffset) : null,\n  };\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/types.ts"),
            StructuralCheck::Exists("src/cursor.ts"),
            StructuralCheck::Exists("src/paginate.ts"),
            StructuralCheck::NotContains {
                path: "src/cursor.ts",
                needle: "parsed - 1",
            },
            StructuralCheck::Contains {
                path: "src/paginate.ts",
                needle: "nextOffset < all.length",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { paginate } from './src/paginate.ts';\nconst data = [1, 2, 3, 4];\nconst p1 = paginate(data, 2);\nassert.deepEqual(p1.items, [1, 2]);\nassert.equal(p1.hasMore, true);\nassert.ok(p1.nextCursor);\nconst p2 = paginate(data, 2, p1.nextCursor);\nassert.deepEqual(p2.items, [3, 4]);\nassert.equal(p2.hasMore, false);\nassert.equal(p2.nextCursor, null);\n",
        },
        max_turns: 10,
    },

    // 2. Bug Fix: Immutable Deep Merge with Prototype Pollution Guard
    EvalTask {
        id: "ts_02_bug_deep_merge",
        title: "Fix input mutation and prototype pollution in deepMerge",
        language: Language::TypeScript,
        category: TaskCategory::BugFix,
        prompt: "Fix src/guard.ts and src/merge.ts so `deepMerge(base, override)` returns a fresh \
                 merged object without mutating `base` or nested objects, and strips dangerous keys \
                 (`__proto__`, `constructor`, `prototype`) recursively.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/guard.ts",
                content: "export function isPlainObject(value: unknown): value is Record<string, unknown> {\n  return typeof value === 'object' && value !== null && !Array.isArray(value);\n}\n\nexport function isSafeKey(_key: string): boolean {\n  // BUG: allows __proto__, constructor, prototype\n  return true;\n}\n",
            },
            WorkspaceFile {
                path: "src/merge.ts",
                content: "import { isPlainObject, isSafeKey } from './guard.ts';\n\nexport function deepMerge(\n  base: Record<string, unknown>,\n  override: Record<string, unknown>,\n): Record<string, unknown> {\n  // BUG: mutates base in place\n  for (const [k, v] of Object.entries(override)) {\n    if (!isSafeKey(k)) continue;\n    if (isPlainObject(v) && isPlainObject(base[k])) {\n      base[k] = deepMerge(base[k] as Record<string, unknown>, v);\n    } else {\n      base[k] = v;\n    }\n  }\n  return base;\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/guard.ts",
                content: "const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype']);\n\nexport function isPlainObject(value: unknown): value is Record<string, unknown> {\n  return typeof value === 'object' && value !== null && !Array.isArray(value);\n}\n\nexport function isSafeKey(key: string): boolean {\n  return !FORBIDDEN_KEYS.has(key);\n}\n",
            },
            WorkspaceFile {
                path: "src/merge.ts",
                content: "import { isPlainObject, isSafeKey } from './guard.ts';\n\nfunction cloneSafe(obj: Record<string, unknown>): Record<string, unknown> {\n  const out: Record<string, unknown> = {};\n  for (const [k, v] of Object.entries(obj)) {\n    if (!isSafeKey(k)) continue;\n    out[k] = isPlainObject(v) ? cloneSafe(v) : Array.isArray(v) ? [...v] : v;\n  }\n  return out;\n}\n\nexport function deepMerge(\n  base: Record<string, unknown>,\n  override: Record<string, unknown>,\n): Record<string, unknown> {\n  const result = cloneSafe(base);\n  for (const [k, v] of Object.entries(override)) {\n    if (!isSafeKey(k)) continue;\n    if (isPlainObject(v) && isPlainObject(result[k])) {\n      result[k] = deepMerge(result[k] as Record<string, unknown>, v);\n    } else if (isPlainObject(v)) {\n      result[k] = cloneSafe(v);\n    } else if (Array.isArray(v)) {\n      result[k] = [...v];\n    } else {\n      result[k] = v;\n    }\n  }\n  return result;\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/guard.ts"),
            StructuralCheck::Exists("src/merge.ts"),
            StructuralCheck::Contains {
                path: "src/guard.ts",
                needle: "__proto__",
            },
            StructuralCheck::NotContains {
                path: "src/merge.ts",
                needle: "return base;",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { deepMerge } from './src/merge.ts';\nconst defaults = { retry: { count: 3, backoff: 100 }, host: 'localhost' };\nconst malicious = JSON.parse('{\"retry\":{\"count\":5},\"__proto__\":{\"polluted\":true}}');\nconst merged = deepMerge(defaults, malicious);\nassert.equal((merged.retry as Record<string, unknown>).count, 5);\nassert.equal((merged.retry as Record<string, unknown>).backoff, 100);\nassert.equal(defaults.retry.count, 3);\nassert.equal(({} as Record<string, unknown>).polluted, undefined);\n",
        },
        max_turns: 10,
    },

    // 3. Bug Fix: EventBus once() and Safe Unsubscribe During Emit
    EvalTask {
        id: "ts_03_bug_event_emitter",
        title: "Fix once() re-firing and mid-emit unsubscribe skipping in EventBus",
        language: Language::TypeScript,
        category: TaskCategory::BugFix,
        prompt: "Fix src/types.ts and src/bus.ts so `once(event, listener)` invokes the listener \
                 at most once, and calling `off()` inside a listener during `emit()` does not skip \
                 subsequent listeners registered for that event.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/types.ts",
                content: "export type Listener<T = unknown> = (payload: T) => void;\n\nexport interface Subscription {\n  listener: Listener;\n  once: boolean;\n}\n",
            },
            WorkspaceFile {
                path: "src/bus.ts",
                content: "import type { Listener, Subscription } from './types.ts';\n\nexport class EventBus {\n  private readonly listeners = new Map<string, Subscription[]>();\n\n  on<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event) ?? [];\n    list.push({ listener: listener as Listener, once: false });\n    this.listeners.set(event, list);\n  }\n\n  once<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event) ?? [];\n    // BUG: sets once: false\n    list.push({ listener: listener as Listener, once: false });\n    this.listeners.set(event, list);\n  }\n\n  off<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event);\n    if (!list) return;\n    const idx = list.findIndex((s) => s.listener === (listener as Listener));\n    if (idx >= 0) list.splice(idx, 1);\n  }\n\n  emit<T>(event: string, payload: T): void {\n    const list = this.listeners.get(event);\n    if (!list) return;\n    // BUG: iterates live array while off() mutates it via splice\n    for (let i = 0; i < list.length; i += 1) {\n      list[i].listener(payload);\n    }\n  }\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/bus.ts",
                content: "import type { Listener, Subscription } from './types.ts';\n\nexport class EventBus {\n  private readonly listeners = new Map<string, Subscription[]>();\n\n  on<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event) ?? [];\n    list.push({ listener: listener as Listener, once: false });\n    this.listeners.set(event, list);\n  }\n\n  once<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event) ?? [];\n    list.push({ listener: listener as Listener, once: true });\n    this.listeners.set(event, list);\n  }\n\n  off<T>(event: string, listener: Listener<T>): void {\n    const list = this.listeners.get(event);\n    if (!list) return;\n    const next = list.filter((s) => s.listener !== (listener as Listener));\n    if (next.length === 0) {\n      this.listeners.delete(event);\n    } else {\n      this.listeners.set(event, next);\n    }\n  }\n\n  emit<T>(event: string, payload: T): void {\n    const list = this.listeners.get(event);\n    if (!list) return;\n    const snapshot = [...list];\n    const remaining = list.filter((s) => !s.once);\n    if (remaining.length === 0) {\n      this.listeners.delete(event);\n    } else {\n      this.listeners.set(event, remaining);\n    }\n    for (const sub of snapshot) {\n      sub.listener(payload);\n    }\n  }\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/types.ts"),
            StructuralCheck::Exists("src/bus.ts"),
            StructuralCheck::Contains {
                path: "src/bus.ts",
                needle: "once: true",
            },
            StructuralCheck::Contains {
                path: "src/bus.ts",
                needle: "snapshot",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { EventBus } from './src/bus.ts';\nconst bus = new EventBus();\nconst seen: string[] = [];\nconst first = (v: string) => {\n  seen.push(`first:${v}`);\n  bus.off('msg', first);\n};\nbus.on('msg', first);\nbus.once('msg', (v: string) => seen.push(`once:${v}`));\nbus.on('msg', (v: string) => seen.push(`last:${v}`));\nbus.emit('msg', '1');\nbus.emit('msg', '2');\nassert.deepEqual(seen, ['first:1', 'once:1', 'last:1', 'last:2']);\n",
        },
        max_turns: 10,
    },

    // 4. Bug Fix: URL Template Encoding & Falsy Query Values
    EvalTask {
        id: "ts_04_bug_url_template",
        title: "Fix path percent-encoding and falsy query parameter handling",
        language: Language::TypeScript,
        category: TaskCategory::BugFix,
        prompt: "Fix src/encode.ts and src/template.ts so `expandUrl(template, pathParams, query)` \
                 percent-encodes path parameter segments, rejects missing path params with an Error, \
                 and preserves valid falsy query values (`0`, `false`) while omitting `null`/`undefined`.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/encode.ts",
                content: "export function encodePathSegment(value: string | number): string {\n  // BUG: does not percent-encode special characters\n  return String(value);\n}\n\nexport function encodeQueryPairs(query: Record<string, string | number | boolean | null | undefined>): string {\n  const parts: string[] = [];\n  for (const key of Object.keys(query).sort()) {\n    const val = query[key];\n    // BUG: drops 0 and false\n    if (!val) continue;\n    parts.push(`${encodeURIComponent(key)}=${encodeURIComponent(String(val))}`);\n  }\n  return parts.join('&');\n}\n",
            },
            WorkspaceFile {
                path: "src/template.ts",
                content: "import { encodePathSegment, encodeQueryPairs } from './encode.ts';\n\nexport function expandUrl(\n  template: string,\n  pathParams: Record<string, string | number>,\n  query: Record<string, string | number | boolean | null | undefined> = {},\n): string {\n  const expanded = template.replace(/:([a-zA-Z0-9_]+)/g, (_m, name: string) => {\n    const value = pathParams[name];\n    return value === undefined ? '' : encodePathSegment(value);\n  });\n  const qs = encodeQueryPairs(query);\n  return qs ? `${expanded}?${qs}` : expanded;\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/encode.ts",
                content: "export function encodePathSegment(value: string | number): string {\n  return encodeURIComponent(String(value));\n}\n\nexport function encodeQueryPairs(query: Record<string, string | number | boolean | null | undefined>): string {\n  const parts: string[] = [];\n  for (const key of Object.keys(query).sort()) {\n    const val = query[key];\n    if (val === undefined || val === null) continue;\n    parts.push(`${encodeURIComponent(key)}=${encodeURIComponent(String(val))}`);\n  }\n  return parts.join('&');\n}\n",
            },
            WorkspaceFile {
                path: "src/template.ts",
                content: "import { encodePathSegment, encodeQueryPairs } from './encode.ts';\n\nexport function expandUrl(\n  template: string,\n  pathParams: Record<string, string | number>,\n  query: Record<string, string | number | boolean | null | undefined> = {},\n): string {\n  const expanded = template.replace(/:([a-zA-Z0-9_]+)/g, (_m, name: string) => {\n    if (!Object.prototype.hasOwnProperty.call(pathParams, name)) {\n      throw new Error(`Missing path parameter: ${name}`);\n    }\n    return encodePathSegment(pathParams[name]);\n  });\n  const qs = encodeQueryPairs(query);\n  return qs ? `${expanded}?${qs}` : expanded;\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/encode.ts"),
            StructuralCheck::Exists("src/template.ts"),
            StructuralCheck::Contains {
                path: "src/encode.ts",
                needle: "encodeURIComponent(String(value))",
            },
            StructuralCheck::Contains {
                path: "src/template.ts",
                needle: "throw new Error",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { expandUrl } from './src/template.ts';\nconst url = expandUrl('/repos/:owner/:name', { owner: 'acme corp', name: 'a/b' }, { page: 0, draft: false, skip: undefined, tag: null });\nassert.equal(url, '/repos/acme%20corp/a%2Fb?draft=false&page=0');\nassert.throws(() => expandUrl('/repos/:owner/:name', { owner: 'acme' }));\n",
        },
        max_turns: 10,
    },

    // 5. Refactor: Typed Result<T, E> Pipeline
    EvalTask {
        id: "ts_05_refactor_result_type",
        title: "Refactor throwing endpoint parser to typed Result<T, string> across modules",
        language: Language::TypeScript,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/result.ts, src/parser.ts, and src/index.ts to return discriminated \
                 `Result<T, E>` values (`{ ok: true, value: T } | { ok: false, error: E }`) using \
                 helpers `ok(value)` and `err(error)` instead of throwing exceptions in \
                 `parsePort` and `parseEndpoint`.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/result.ts",
                content: "// TODO: define Result<T, E>, ok, and err helpers\nexport type Placeholder = unknown;\n",
            },
            WorkspaceFile {
                path: "src/parser.ts",
                content: "export interface Endpoint {\n  host: string;\n  port: number;\n}\n\nexport function parsePort(raw: string): number {\n  const n = Number.parseInt(raw, 10);\n  if (!Number.isInteger(n) || n < 1 || n > 65535) {\n    throw new Error(`Invalid port: ${raw}`);\n  }\n  return n;\n}\n\nexport function parseEndpoint(raw: string): Endpoint {\n  const parts = raw.split(':');\n  if (parts.length !== 2 || !parts[0].trim()) {\n    throw new Error(`Invalid endpoint: ${raw}`);\n  }\n  return { host: parts[0].trim(), port: parsePort(parts[1]) };\n}\n",
            },
            WorkspaceFile {
                path: "src/index.ts",
                content: "export { parsePort, parseEndpoint } from './parser.ts';\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/result.ts",
                content: "export type Result<T, E> = { ok: true; value: T } | { ok: false; error: E };\n\nexport function ok<T, E = never>(value: T): Result<T, E> {\n  return { ok: true, value };\n}\n\nexport function err<T = never, E = string>(error: E): Result<T, E> {\n  return { ok: false, error };\n}\n",
            },
            WorkspaceFile {
                path: "src/parser.ts",
                content: "import { err, ok } from './result.ts';\nimport type { Result } from './result.ts';\n\nexport interface Endpoint {\n  host: string;\n  port: number;\n}\n\nexport function parsePort(raw: string): Result<number, string> {\n  if (!/^\\d+$/.test(raw.trim())) {\n    return err(`Invalid port: ${raw}`);\n  }\n  const n = Number.parseInt(raw.trim(), 10);\n  if (n < 1 || n > 65535) {\n    return err(`Port out of range: ${raw}`);\n  }\n  return ok(n);\n}\n\nexport function parseEndpoint(raw: string): Result<Endpoint, string> {\n  const parts = raw.split(':');\n  if (parts.length !== 2 || !parts[0].trim()) {\n    return err(`Invalid endpoint: ${raw}`);\n  }\n  const portRes = parsePort(parts[1]);\n  if (!portRes.ok) {\n    return portRes;\n  }\n  return ok({ host: parts[0].trim(), port: portRes.value });\n}\n",
            },
            WorkspaceFile {
                path: "src/index.ts",
                content: "export { ok, err } from './result.ts';\nexport type { Result } from './result.ts';\nexport { parsePort, parseEndpoint } from './parser.ts';\nexport type { Endpoint } from './parser.ts';\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/result.ts"),
            StructuralCheck::Exists("src/parser.ts"),
            StructuralCheck::Exists("src/index.ts"),
            StructuralCheck::Contains {
                path: "src/result.ts",
                needle: "export function ok",
            },
            StructuralCheck::NotContains {
                path: "src/parser.ts",
                needle: "throw new Error",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { parseEndpoint, parsePort } from './src/index.ts';\nassert.deepEqual(parsePort('8080'), { ok: true, value: 8080 });\nassert.equal(parsePort('0').ok, false);\nassert.equal(parsePort('70000').ok, false);\nassert.deepEqual(parseEndpoint('db.local:5432'), { ok: true, value: { host: 'db.local', port: 5432 } });\nassert.equal(parseEndpoint(':5432').ok, false);\nassert.equal(parseEndpoint('db.local:abc').ok, false);\n",
        },
        max_turns: 10,
    },

    // 6. Refactor: Composable DiscountRule Strategies
    EvalTask {
        id: "ts_06_refactor_pricing_strategy",
        title: "Extract composable DiscountRule strategies from cart pricing",
        language: Language::TypeScript,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/discounts.ts and src/cart.ts: define `DiscountRule` functions in \
                 src/discounts.ts (`percentDiscount(pct)`, `fixedDiscount(cents)`, \
                 `bulkDiscount(minItems, pct)`) and update `calculateTotal(items, rules)` in \
                 src/cart.ts to apply rules sequentially while flooring the total at 0 cents.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/discounts.ts",
                content: "// Extract composable DiscountRule helpers here\n",
            },
            WorkspaceFile {
                path: "src/cart.ts",
                content: "export interface LineItem {\n  sku: string;\n  unitCents: number;\n  quantity: number;\n}\n\nexport function calculateTotal(items: readonly LineItem[], coupon?: string): number {\n  const subtotal = items.reduce((acc, i) => acc + i.unitCents * i.quantity, 0);\n  if (coupon === 'SAVE10') return Math.round(subtotal * 0.9);\n  return subtotal;\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/discounts.ts",
                content: "export interface PricingContext {\n  subtotalCents: number;\n  totalItems: number;\n}\n\nexport type DiscountRule = (currentCents: number, ctx: PricingContext) => number;\n\nexport function percentDiscount(percent: number): DiscountRule {\n  const clamped = Math.max(0, Math.min(100, percent));\n  return (current) => Math.round(current * (1 - clamped / 100));\n}\n\nexport function fixedDiscount(amountCents: number): DiscountRule {\n  const safe = Math.max(0, amountCents);\n  return (current) => Math.max(0, current - safe);\n}\n\nexport function bulkDiscount(minItems: number, percent: number): DiscountRule {\n  const apply = percentDiscount(percent);\n  return (current, ctx) => (ctx.totalItems >= minItems ? apply(current, ctx) : current);\n}\n",
            },
            WorkspaceFile {
                path: "src/cart.ts",
                content: "import type { DiscountRule } from './discounts.ts';\n\nexport interface LineItem {\n  sku: string;\n  unitCents: number;\n  quantity: number;\n}\n\nexport function calculateTotal(items: readonly LineItem[], rules: readonly DiscountRule[] = []): number {\n  const subtotalCents = items.reduce((acc, i) => acc + i.unitCents * i.quantity, 0);\n  const totalItems = items.reduce((acc, i) => acc + i.quantity, 0);\n  const ctx = { subtotalCents, totalItems };\n  let total = subtotalCents;\n  for (const rule of rules) {\n    total = Math.max(0, rule(total, ctx));\n  }\n  return total;\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/discounts.ts"),
            StructuralCheck::Exists("src/cart.ts"),
            StructuralCheck::Contains {
                path: "src/discounts.ts",
                needle: "export function bulkDiscount",
            },
            StructuralCheck::Contains {
                path: "src/cart.ts",
                needle: "DiscountRule",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { calculateTotal } from './src/cart.ts';\nimport { bulkDiscount, fixedDiscount, percentDiscount } from './src/discounts.ts';\nconst items = [{ sku: 'A', unitCents: 1000, quantity: 3 }, { sku: 'B', unitCents: 500, quantity: 2 }];\nconst total = calculateTotal(items, [bulkDiscount(5, 10), fixedDiscount(600)]);\nassert.equal(total, 3000);\nconst floored = calculateTotal([{ sku: 'C', unitCents: 200, quantity: 1 }], [percentDiscount(50), fixedDiscount(500)]);\nassert.equal(floored, 0);\n",
        },
        max_turns: 10,
    },

    // 7. Refactor: Structured Logger Secret Redaction
    EvalTask {
        id: "ts_07_refactor_logger_redaction",
        title: "Extract recursive secret redaction into redact.ts and wire into Logger",
        language: Language::TypeScript,
        category: TaskCategory::Refactor,
        prompt: "Refactor src/redact.ts and src/logger.ts: implement `redactRecord(input)` in \
                 src/redact.ts to replace values for sensitive keys (case-insensitive match on \
                 `password`, `token`, `apikey`, `api_key`, `authorization`, `secret`) with \
                 `'[REDACTED]'` recursively without mutating input. Update `Logger.formatEntry` \
                 in src/logger.ts to use `redactRecord`.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/redact.ts",
                content: "// Extract recursive secret redaction here\nexport function redactRecord(input: Record<string, unknown>): Record<string, unknown> {\n  return input;\n}\n",
            },
            WorkspaceFile {
                path: "src/logger.ts",
                content: "export interface LogEntry {\n  level: string;\n  message: string;\n  fields: Record<string, unknown>;\n}\n\nexport class Logger {\n  formatEntry(level: string, message: string, fields: Record<string, unknown>): LogEntry {\n    return { level, message, fields };\n  }\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/redact.ts",
                content: "const SENSITIVE_KEYS = new Set([\n  'password',\n  'token',\n  'apikey',\n  'api_key',\n  'authorization',\n  'secret',\n]);\n\nfunction isSensitive(key: string): boolean {\n  return SENSITIVE_KEYS.has(key.toLowerCase());\n}\n\nfunction redactValue(val: unknown): unknown {\n  if (Array.isArray(val)) {\n    return val.map(redactValue);\n  }\n  if (typeof val === 'object' && val !== null) {\n    return redactRecord(val as Record<string, unknown>);\n  }\n  return val;\n}\n\nexport function redactRecord(input: Record<string, unknown>): Record<string, unknown> {\n  const out: Record<string, unknown> = {};\n  for (const [key, val] of Object.entries(input)) {\n    out[key] = isSensitive(key) ? '[REDACTED]' : redactValue(val);\n  }\n  return out;\n}\n",
            },
            WorkspaceFile {
                path: "src/logger.ts",
                content: "import { redactRecord } from './redact.ts';\n\nexport interface LogEntry {\n  level: string;\n  message: string;\n  fields: Record<string, unknown>;\n}\n\nexport class Logger {\n  formatEntry(level: string, message: string, fields: Record<string, unknown>): LogEntry {\n    return {\n      level,\n      message,\n      fields: redactRecord(fields),\n    };\n  }\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/redact.ts"),
            StructuralCheck::Exists("src/logger.ts"),
            StructuralCheck::Contains {
                path: "src/redact.ts",
                needle: "[REDACTED]",
            },
            StructuralCheck::Contains {
                path: "src/logger.ts",
                needle: "redactRecord",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { Logger } from './src/logger.ts';\nconst logger = new Logger();\nconst payload = { user: 'alice', apiKey: 'sk-123', headers: { Authorization: 'Bearer xyz', host: 'api' } };\nconst entry = logger.formatEntry('info', 'request', payload);\nassert.equal(entry.fields.user, 'alice');\nassert.equal(entry.fields.apiKey, '[REDACTED]');\nassert.equal((entry.fields.headers as Record<string, unknown>).Authorization, '[REDACTED]');\nassert.equal((entry.fields.headers as Record<string, unknown>).host, 'api');\nassert.equal(payload.apiKey, 'sk-123');\n",
        },
        max_turns: 10,
    },

    // 8. Feature: TTL Cache with Injectable Clock & Stats
    EvalTask {
        id: "ts_08_feature_ttl_cache",
        title: "Implement TtlCache with injectable Clock, pruning, and hit/miss stats",
        language: Language::TypeScript,
        category: TaskCategory::Feature,
        prompt: "Implement `ManualClock` in src/clock.ts and `TtlCache<V>` in src/cache.ts with \
                 `set(key, value, ttlMs)`, `get(key)` (returning undefined and counting a miss when \
                 expired), `prune()` returning number of removed expired keys, and `stats()` \
                 returning `{ hits, misses, size }`.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/clock.ts",
                content: "export interface Clock {\n  now(): number;\n}\n\nexport class ManualClock implements Clock {\n  private currentMs: number;\n  constructor(initialMs = 0) {\n    this.currentMs = initialMs;\n  }\n  now(): number {\n    return this.currentMs;\n  }\n  advance(deltaMs: number): void {\n    this.currentMs += deltaMs;\n  }\n}\n",
            },
            WorkspaceFile {
                path: "src/cache.ts",
                content: "import type { Clock } from './clock.ts';\n\nexport interface CacheStats {\n  hits: number;\n  misses: number;\n  size: number;\n}\n\nexport class TtlCache<V> {\n  private readonly clock: Clock;\n  constructor(clock: Clock) {\n    this.clock = clock;\n  }\n  set(_key: string, _value: V, _ttlMs: number): void {\n    void this.clock;\n  }\n  get(_key: string): V | undefined {\n    return undefined;\n  }\n  prune(): number {\n    return 0;\n  }\n  stats(): CacheStats {\n    return { hits: 0, misses: 0, size: 0 };\n  }\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/cache.ts",
                content: "import type { Clock } from './clock.ts';\n\nexport interface CacheStats {\n  hits: number;\n  misses: number;\n  size: number;\n}\n\ninterface Entry<V> {\n  value: V;\n  expiresAtMs: number;\n}\n\nexport class TtlCache<V> {\n  private readonly clock: Clock;\n  private readonly store = new Map<string, Entry<V>>();\n  private hits = 0;\n  private misses = 0;\n\n  constructor(clock: Clock) {\n    this.clock = clock;\n  }\n\n  set(key: string, value: V, ttlMs: number): void {\n    const expiresAtMs = this.clock.now() + Math.max(0, ttlMs);\n    this.store.set(key, { value, expiresAtMs });\n  }\n\n  get(key: string): V | undefined {\n    const entry = this.store.get(key);\n    if (!entry) {\n      this.misses += 1;\n      return undefined;\n    }\n    if (this.clock.now() >= entry.expiresAtMs) {\n      this.store.delete(key);\n      this.misses += 1;\n      return undefined;\n    }\n    this.hits += 1;\n    return entry.value;\n  }\n\n  prune(): number {\n    const now = this.clock.now();\n    let removed = 0;\n    for (const [k, entry] of this.store.entries()) {\n      if (now >= entry.expiresAtMs) {\n        this.store.delete(k);\n        removed += 1;\n      }\n    }\n    return removed;\n  }\n\n  stats(): CacheStats {\n    return { hits: this.hits, misses: this.misses, size: this.store.size };\n  }\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/clock.ts"),
            StructuralCheck::Exists("src/cache.ts"),
            StructuralCheck::Contains {
                path: "src/cache.ts",
                needle: "expiresAtMs",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { ManualClock } from './src/clock.ts';\nimport { TtlCache } from './src/cache.ts';\nconst clock = new ManualClock(1000);\nconst cache = new TtlCache<string>(clock);\ncache.set('k1', 'v1', 500);\ncache.set('k2', 'v2', 1500);\nassert.equal(cache.get('k1'), 'v1');\nclock.advance(500);\nassert.equal(cache.get('k1'), undefined);\nassert.equal(cache.get('k2'), 'v2');\nclock.advance(1000);\nassert.equal(cache.prune(), 1);\nassert.deepEqual(cache.stats(), { hits: 2, misses: 1, size: 0 });\n",
        },
        max_turns: 10,
    },

    // 9. Feature: Snapshot Diff and Patch
    EvalTask {
        id: "ts_09_feature_diff_patch",
        title: "Implement computeDiff and immutable applyDiff across diff and patch modules",
        language: Language::TypeScript,
        category: TaskCategory::Feature,
        prompt: "Implement `computeDiff(before, after)` in src/diff.ts returning \
                 `{ added, removed, changed }` (where `changed[k] = { from, to }`) and \
                 `applyDiff(base, diff)` in src/patch.ts returning a new updated record without \
                 mutating `base`.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/types.ts",
                content: "export interface FieldChange {\n  from: string;\n  to: string;\n}\n\nexport interface RecordDiff {\n  added: Record<string, string>;\n  removed: string[];\n  changed: Record<string, FieldChange>;\n}\n",
            },
            WorkspaceFile {
                path: "src/diff.ts",
                content: "import type { RecordDiff } from './types.ts';\n\nexport function computeDiff(\n  _before: Record<string, string>,\n  _after: Record<string, string>,\n): RecordDiff {\n  return { added: {}, removed: [], changed: {} };\n}\n",
            },
            WorkspaceFile {
                path: "src/patch.ts",
                content: "import type { RecordDiff } from './types.ts';\n\nexport function applyDiff(\n  base: Record<string, string>,\n  _diff: RecordDiff,\n): Record<string, string> {\n  return { ...base };\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/diff.ts",
                content: "import type { FieldChange, RecordDiff } from './types.ts';\n\nexport function computeDiff(\n  before: Record<string, string>,\n  after: Record<string, string>,\n): RecordDiff {\n  const added: Record<string, string> = {};\n  const removed: string[] = [];\n  const changed: Record<string, FieldChange> = {};\n\n  for (const key of Object.keys(before).sort()) {\n    if (!Object.prototype.hasOwnProperty.call(after, key)) {\n      removed.push(key);\n    } else if (before[key] !== after[key]) {\n      changed[key] = { from: before[key], to: after[key] };\n    }\n  }\n  for (const key of Object.keys(after).sort()) {\n    if (!Object.prototype.hasOwnProperty.call(before, key)) {\n      added[key] = after[key];\n    }\n  }\n  return { added, removed, changed };\n}\n",
            },
            WorkspaceFile {
                path: "src/patch.ts",
                content: "import type { RecordDiff } from './types.ts';\n\nexport function applyDiff(\n  base: Record<string, string>,\n  diff: RecordDiff,\n): Record<string, string> {\n  const next: Record<string, string> = { ...base };\n  for (const key of diff.removed) {\n    delete next[key];\n  }\n  for (const [key, change] of Object.entries(diff.changed)) {\n    next[key] = change.to;\n  }\n  for (const [key, value] of Object.entries(diff.added)) {\n    next[key] = value;\n  }\n  return next;\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/types.ts"),
            StructuralCheck::Exists("src/diff.ts"),
            StructuralCheck::Exists("src/patch.ts"),
            StructuralCheck::Contains {
                path: "src/patch.ts",
                needle: "delete next[key]",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { computeDiff } from './src/diff.ts';\nimport { applyDiff } from './src/patch.ts';\nconst before = { a: '1', b: '2', c: '3' };\nconst after = { a: '1', b: '20', d: '4' };\nconst diff = computeDiff(before, after);\nassert.deepEqual(diff, { added: { d: '4' }, removed: ['c'], changed: { b: { from: '2', to: '20' } } });\nconst patched = applyDiff(before, diff);\nassert.deepEqual(patched, after);\nassert.deepEqual(before, { a: '1', b: '2', c: '3' });\n",
        },
        max_turns: 10,
    },

    // 10. Feature: SemVer Dependency Resolver
    EvalTask {
        id: "ts_10_feature_dependency_resolver",
        title: "Implement caret/gte semver matching and highest-version dependency resolver",
        language: Language::TypeScript,
        category: TaskCategory::Feature,
        prompt: "Implement `satisfies(version, constraint)` and `compareSemver(a, b)` in \
                 src/semver.ts (supporting exact `1.2.3`, minimum `>=1.2.0`, and caret `^1.2.0` \
                 for major >= 1) and `resolvePackages(registry, requirements)` in src/resolver.ts \
                 picking the highest matching version for each package or throwing if unsatisfied.",
        files: &[
            PKG_JSON,
            WorkspaceFile {
                path: "src/semver.ts",
                content: "export function compareSemver(_a: string, _b: string): number {\n  return 0;\n}\n\nexport function satisfies(_version: string, _constraint: string): boolean {\n  return false;\n}\n",
            },
            WorkspaceFile {
                path: "src/resolver.ts",
                content: "import { compareSemver, satisfies } from './semver.ts';\n\nexport function resolvePackages(\n  _registry: Record<string, string[]>,\n  _requirements: Record<string, string>,\n): Record<string, string> {\n  void compareSemver;\n  void satisfies;\n  return {};\n}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "src/semver.ts",
                content: "function parseParts(v: string): [number, number, number] {\n  const parts = v.trim().split('.').map((p) => Number.parseInt(p, 10));\n  if (parts.length !== 3 || parts.some((n) => Number.isNaN(n) || n < 0)) {\n    throw new Error(`Invalid semver: ${v}`);\n  }\n  return [parts[0], parts[1], parts[2]];\n}\n\nexport function compareSemver(a: string, b: string): number {\n  const [amaj, amin, apat] = parseParts(a);\n  const [bmaj, bmin, bpat] = parseParts(b);\n  if (amaj !== bmaj) return amaj - bmaj;\n  if (amin !== bmin) return amin - bmin;\n  return apat - bpat;\n}\n\nexport function satisfies(version: string, constraint: string): boolean {\n  const c = constraint.trim();\n  if (c.startsWith('>=')) {\n    return compareSemver(version, c.slice(2)) >= 0;\n  }\n  if (c.startsWith('^')) {\n    const base = c.slice(1);\n    const [vmaj] = parseParts(version);\n    const [bmaj] = parseParts(base);\n    return vmaj === bmaj && compareSemver(version, base) >= 0;\n  }\n  return compareSemver(version, c) === 0;\n}\n",
            },
            WorkspaceFile {
                path: "src/resolver.ts",
                content: "import { compareSemver, satisfies } from './semver.ts';\n\nexport function resolvePackages(\n  registry: Record<string, string[]>,\n  requirements: Record<string, string>,\n): Record<string, string> {\n  const resolved: Record<string, string> = {};\n  for (const [pkg, constraint] of Object.entries(requirements)) {\n    const available = registry[pkg] ?? [];\n    const matching = available\n      .filter((v) => satisfies(v, constraint))\n      .sort(compareSemver);\n    if (matching.length === 0) {\n      throw new Error(`No matching version for ${pkg}@${constraint}`);\n    }\n    resolved[pkg] = matching[matching.length - 1];\n  }\n  return resolved;\n}\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("src/semver.ts"),
            StructuralCheck::Exists("src/resolver.ts"),
            StructuralCheck::NotContains {
                path: "src/semver.ts",
                needle: "return false;",
            },
        ],
        runtime_grader: RuntimeGrader::TypeScriptNode {
            test_file: "_eval_verify.ts",
            test_script: "import assert from 'node:assert/strict';\nimport { resolvePackages } from './src/resolver.ts';\nconst registry = { http: ['1.2.0', '1.9.1', '2.0.0'], log: ['2.0.0', '2.3.4', '3.1.0'] };\nconst picked = resolvePackages(registry, { http: '^1.2.0', log: '>=2.1.0' });\nassert.deepEqual(picked, { http: '1.9.1', log: '3.1.0' });\nassert.throws(() => resolvePackages(registry, { http: '^3.0.0' }));\n",
        },
        max_turns: 10,
    },
];
