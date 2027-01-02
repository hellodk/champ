//! 10 self-contained multi-file Python benchmark tasks (4 bug fixes, 3 refactors, 3 features).

use super::types::{
    EvalTask, Language, RuntimeGrader, StructuralCheck, TaskCategory, WorkspaceFile,
};

pub const PYTHON_TASKS: &[EvalTask] = &[
    // 1. Bug Fix: Interval Merger
    EvalTask {
        id: "py_01_bug_interval_merge",
        title: "Fix unsorted and touching interval merging in scheduler package",
        language: Language::Python,
        category: TaskCategory::BugFix,
        prompt: "Fix scheduler/interval.py and scheduler/merger.py so `merge_intervals(intervals)` \
                 sorts unsorted inputs by `(start, end)` and merges overlapping OR touching \
                 intervals (e.g. `[1, 3]` and `[3, 5]` merge into `[1, 5]`) without mutating input.",
        files: &[
            WorkspaceFile {
                path: "scheduler/__init__.py",
                content: "from .interval import Interval\nfrom .merger import merge_intervals\n\n__all__ = ['Interval', 'merge_intervals']\n",
            },
            WorkspaceFile {
                path: "scheduler/interval.py",
                content: "from dataclasses import dataclass\n\n@dataclass(frozen=True)\nclass Interval:\n    start: int\n    end: int\n\n    def overlaps(self, other: 'Interval') -> bool:\n        # BUG: strict < misses touching intervals\n        return other.start < self.end\n",
            },
            WorkspaceFile {
                path: "scheduler/merger.py",
                content: "from typing import Iterable, List\nfrom .interval import Interval\n\ndef merge_intervals(intervals: Iterable[Interval]) -> List[Interval]:\n    items = list(intervals)\n    if not items:\n        return []\n    # BUG: forgets to sort unsorted inputs\n    merged = [items[0]]\n    for cur in items[1:]:\n        prev = merged[-1]\n        if prev.overlaps(cur):\n            merged[-1] = Interval(prev.start, max(prev.end, cur.end))\n        else:\n            merged.append(cur)\n    return merged\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "scheduler/interval.py",
                content: "from dataclasses import dataclass\n\n@dataclass(frozen=True)\nclass Interval:\n    start: int\n    end: int\n\n    def overlaps_or_touches(self, other: 'Interval') -> bool:\n        return other.start <= self.end and self.start <= other.end\n",
            },
            WorkspaceFile {
                path: "scheduler/merger.py",
                content: "from typing import Iterable, List\nfrom .interval import Interval\n\ndef merge_intervals(intervals: Iterable[Interval]) -> List[Interval]:\n    items = sorted(intervals, key=lambda iv: (iv.start, iv.end))\n    if not items:\n        return []\n    merged = [items[0]]\n    for cur in items[1:]:\n        prev = merged[-1]\n        if prev.overlaps_or_touches(cur):\n            merged[-1] = Interval(prev.start, max(prev.end, cur.end))\n        else:\n            merged.append(cur)\n    return merged\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("scheduler/__init__.py"),
            StructuralCheck::Exists("scheduler/interval.py"),
            StructuralCheck::Exists("scheduler/merger.py"),
            StructuralCheck::Contains {
                path: "scheduler/merger.py",
                needle: "sorted(",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from scheduler import Interval, merge_intervals\nraw = [Interval(5, 8), Interval(1, 3), Interval(3, 5), Interval(10, 12)]\nassert merge_intervals(raw) == [Interval(1, 8), Interval(10, 12)]\nassert merge_intervals([]) == []\n",
        },
        max_turns: 10,
    },

    // 2. Bug Fix: Decimal CSV Aggregator
    EvalTask {
        id: "py_02_bug_csv_aggregator",
        title: "Fix Decimal precision, comment skipping, and negative refunds in CSV aggregator",
        language: Language::Python,
        category: TaskCategory::BugFix,
        prompt: "Fix finance/parser.py and finance/report.py so `parse_entries(raw)` ignores blank \
                 and `#` comment lines and parses amounts with `Decimal`, and `totals_by_category` \
                 includes negative refund entries accurately without float drift.",
        files: &[
            WorkspaceFile {
                path: "finance/__init__.py",
                content: "from .parser import parse_entries\nfrom .report import totals_by_category\n\n__all__ = ['parse_entries', 'totals_by_category']\n",
            },
            WorkspaceFile {
                path: "finance/parser.py",
                content: "from typing import List, Tuple\n\ndef parse_entries(raw: str) -> List[Tuple[str, float]]:\n    rows = []\n    for line in raw.splitlines():\n        # BUG: does not skip blank or comment lines and uses float\n        cat, amt = line.split(',')\n        rows.append((cat.strip(), float(amt.strip())))\n    return rows\n",
            },
            WorkspaceFile {
                path: "finance/report.py",
                content: "from typing import Dict, Iterable, Tuple\n\ndef totals_by_category(entries: Iterable[Tuple[str, float]]) -> Dict[str, float]:\n    totals: Dict[str, float] = {}\n    for cat, amt in entries:\n        # BUG: drops negative refunds\n        if amt < 0:\n            continue\n        totals[cat] = totals.get(cat, 0.0) + amt\n    return totals\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "finance/parser.py",
                content: "from decimal import Decimal\nfrom typing import List, Tuple\n\ndef parse_entries(raw: str) -> List[Tuple[str, Decimal]]:\n    rows: List[Tuple[str, Decimal]] = []\n    for line in raw.splitlines():\n        stripped = line.strip()\n        if not stripped or stripped.startswith('#'):\n            continue\n        cat, amt = stripped.split(',', 1)\n        rows.append((cat.strip(), Decimal(amt.strip())))\n    return rows\n",
            },
            WorkspaceFile {
                path: "finance/report.py",
                content: "from decimal import Decimal\nfrom typing import Dict, Iterable, Tuple\n\ndef totals_by_category(entries: Iterable[Tuple[str, Decimal]]) -> Dict[str, Decimal]:\n    totals: Dict[str, Decimal] = {}\n    for cat, amt in entries:\n        totals[cat] = totals.get(cat, Decimal('0')) + amt\n    return totals\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("finance/__init__.py"),
            StructuralCheck::Exists("finance/parser.py"),
            StructuralCheck::Exists("finance/report.py"),
            StructuralCheck::Contains {
                path: "finance/parser.py",
                needle: "Decimal",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from decimal import Decimal\nfrom finance import parse_entries, totals_by_category\nraw = '''\n# monthly ledger\ncloud, 0.10\ncloud, 0.20\ncloud, -0.05\n\nops, 12.50\n'''\nentries = parse_entries(raw)\ntotals = totals_by_category(entries)\nassert totals['cloud'] == Decimal('0.25')\nassert totals['ops'] == Decimal('12.50')\n",
        },
        max_turns: 10,
    },

    // 3. Bug Fix: Case-Insensitive Sorted Prefix Trie
    EvalTask {
        id: "py_03_bug_trie_autocomplete",
        title: "Fix case-insensitive matching and sorted limit in prefix trie",
        language: Language::Python,
        category: TaskCategory::BugFix,
        prompt: "Fix search/node.py and search/trie.py so `Trie.insert(word)` normalizes keys \
                 case-insensitively (storing lowercase normalized words) and \
                 `Trie.suggest(prefix, limit)` returns up to `limit` lexicographically sorted matches.",
        files: &[
            WorkspaceFile {
                path: "search/__init__.py",
                content: "from .trie import Trie\n\n__all__ = ['Trie']\n",
            },
            WorkspaceFile {
                path: "search/node.py",
                content: "from typing import Dict\n\nclass TrieNode:\n    def __init__(self) -> None:\n        self.children: Dict[str, 'TrieNode'] = {}\n        self.is_word: bool = False\n",
            },
            WorkspaceFile {
                path: "search/trie.py",
                content: "from typing import List\nfrom .node import TrieNode\n\nclass Trie:\n    def __init__(self) -> None:\n        self.root = TrieNode()\n\n    def insert(self, word: str) -> None:\n        # BUG: does not normalize case\n        node = self.root\n        for ch in word:\n            node = node.children.setdefault(ch, TrieNode())\n        node.is_word = True\n\n    def suggest(self, prefix: str, limit: int = 5) -> List[str]:\n        node = self.root\n        for ch in prefix:\n            if ch not in node.children:\n                return []\n            node = node.children[ch]\n        results: List[str] = []\n        self._collect(node, prefix, results)\n        # BUG: ignores limit and does not guarantee sorted order\n        return results\n\n    def _collect(self, node: TrieNode, cur: str, out: List[str]) -> None:\n        if node.is_word:\n            out.append(cur)\n        for ch, child in node.children.items():\n            self._collect(child, cur + ch, out)\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "search/trie.py",
                content: "from typing import List\nfrom .node import TrieNode\n\nclass Trie:\n    def __init__(self) -> None:\n        self.root = TrieNode()\n\n    def insert(self, word: str) -> None:\n        normalized = word.strip().lower()\n        if not normalized:\n            return\n        node = self.root\n        for ch in normalized:\n            node = node.children.setdefault(ch, TrieNode())\n        node.is_word = True\n\n    def suggest(self, prefix: str, limit: int = 5) -> List[str]:\n        if limit <= 0:\n            return []\n        normalized = prefix.strip().lower()\n        node = self.root\n        for ch in normalized:\n            if ch not in node.children:\n                return []\n            node = node.children[ch]\n        results: List[str] = []\n        self._collect(node, normalized, results, limit)\n        return results\n\n    def _collect(self, node: TrieNode, cur: str, out: List[str], limit: int) -> None:\n        if len(out) >= limit:\n            return\n        if node.is_word:\n            out.append(cur)\n        for ch in sorted(node.children.keys()):\n            if len(out) >= limit:\n                return\n            self._collect(node.children[ch], cur + ch, out, limit)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("search/__init__.py"),
            StructuralCheck::Exists("search/node.py"),
            StructuralCheck::Exists("search/trie.py"),
            StructuralCheck::Contains {
                path: "search/trie.py",
                needle: ".lower()",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from search import Trie\nt = Trie()\nfor w in ['Deploy', 'debug', 'Dashboard', 'db', 'docs']:\n    t.insert(w)\nassert t.suggest('D', limit=3) == ['dashboard', 'db', 'debug']\nassert t.suggest('DE', limit=5) == ['debug', 'deploy']\nassert t.suggest('z', limit=5) == []\n",
        },
        max_turns: 10,
    },

    // 4. Bug Fix: Environment Template Interpolator
    EvalTask {
        id: "py_04_bug_env_interpolator",
        title: "Fix default fallback and missing variable KeyError in env interpolator",
        language: Language::Python,
        category: TaskCategory::BugFix,
        prompt: "Fix cfg/scanner.py and cfg/resolver.py so `resolve_template(text, env)` expands \
                 `${VAR}` from `env`, supports `${VAR:-default}` when `VAR` is absent or empty, \
                 and raises `KeyError` when a required `${VAR}` without default is missing.",
        files: &[
            WorkspaceFile {
                path: "cfg/__init__.py",
                content: "from .resolver import resolve_template\n\n__all__ = ['resolve_template']\n",
            },
            WorkspaceFile {
                path: "cfg/scanner.py",
                content: "import re\n\n# BUG: pattern does not match :-default expressions\nPLACEHOLDER_RE = re.compile(r'\\$\\{([A-Z0-9_]+)\\}')\n",
            },
            WorkspaceFile {
                path: "cfg/resolver.py",
                content: "from typing import Mapping\nfrom .scanner import PLACEHOLDER_RE\n\ndef resolve_template(text: str, env: Mapping[str, str]) -> str:\n    def replace(match):\n        name = match.group(1)\n        # BUG: leaves unresolved literal instead of raising KeyError\n        return env.get(name, match.group(0))\n    return PLACEHOLDER_RE.sub(replace, text)\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "cfg/scanner.py",
                content: "import re\n\nPLACEHOLDER_RE = re.compile(r'\\$\\{([A-Za-z_][A-Za-z0-9_]*)(?::-(.*?))?\\}')\n",
            },
            WorkspaceFile {
                path: "cfg/resolver.py",
                content: "from typing import Mapping\nfrom .scanner import PLACEHOLDER_RE\n\ndef resolve_template(text: str, env: Mapping[str, str]) -> str:\n    def replace(match):\n        name = match.group(1)\n        default = match.group(2)\n        val = env.get(name)\n        if val is not None and val != '':\n            return val\n        if default is not None:\n            return default\n        raise KeyError(f'Missing required environment variable: {name}')\n    return PLACEHOLDER_RE.sub(replace, text)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("cfg/__init__.py"),
            StructuralCheck::Exists("cfg/scanner.py"),
            StructuralCheck::Exists("cfg/resolver.py"),
            StructuralCheck::Contains {
                path: "cfg/resolver.py",
                needle: "raise KeyError",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from cfg import resolve_template\nassert resolve_template('https://${HOST}:${PORT:-8443}', {'HOST': 'api.local'}) == 'https://api.local:8443'\nassert resolve_template('${PORT:-8443}', {'PORT': ''}) == '8443'\nassert resolve_template('${PORT:-8443}', {'PORT': '9000'}) == '9000'\ntry:\n    resolve_template('${MISSING}', {})\n    raise AssertionError('expected KeyError')\nexcept KeyError:\n    pass\n",
        },
        max_turns: 10,
    },

    // 5. Refactor: Composable Multi-Error User Validators
    EvalTask {
        id: "py_05_refactor_validators",
        title: "Refactor fail-fast registration check into composable multi-error rules",
        language: Language::Python,
        category: TaskCategory::Refactor,
        prompt: "Refactor auth/rules.py and auth/validator.py: extract `check_email`, \
                 `check_password` (>= 8 chars and contains a digit), and `check_role` \
                 (allowed: `'viewer'`, `'editor'`, `'admin'`) into auth/rules.py, and update \
                 `validate_user(payload)` in auth/validator.py to return a list of ALL errors \
                 (empty list when valid).",
        files: &[
            WorkspaceFile {
                path: "auth/__init__.py",
                content: "from .validator import validate_user\n\n__all__ = ['validate_user']\n",
            },
            WorkspaceFile {
                path: "auth/rules.py",
                content: "# Extract individual validation rule functions here\n",
            },
            WorkspaceFile {
                path: "auth/validator.py",
                content: "from typing import Dict, List\n\ndef validate_user(payload: Dict[str, str]) -> List[str]:\n    if '@' not in payload.get('email', ''):\n        return ['invalid email']\n    return []\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "auth/rules.py",
                content: "from typing import Dict, Optional\n\nALLOWED_ROLES = {'viewer', 'editor', 'admin'}\n\ndef check_email(payload: Dict[str, str]) -> Optional[str]:\n    email = payload.get('email', '').strip()\n    if '@' not in email or '.' not in email.split('@', 1)[-1]:\n        return 'invalid email'\n    return None\n\ndef check_password(payload: Dict[str, str]) -> Optional[str]:\n    pw = payload.get('password', '')\n    if len(pw) < 8 or not any(ch.isdigit() for ch in pw):\n        return 'password must be at least 8 characters and include a digit'\n    return None\n\ndef check_role(payload: Dict[str, str]) -> Optional[str]:\n    role = payload.get('role', '')\n    if role not in ALLOWED_ROLES:\n        return f'unsupported role: {role}'\n    return None\n",
            },
            WorkspaceFile {
                path: "auth/validator.py",
                content: "from typing import Callable, Dict, List, Optional\nfrom .rules import check_email, check_password, check_role\n\nRule = Callable[[Dict[str, str]], Optional[str]]\nDEFAULT_RULES: List[Rule] = [check_email, check_password, check_role]\n\ndef validate_user(payload: Dict[str, str]) -> List[str]:\n    errors: List[str] = []\n    for rule in DEFAULT_RULES:\n        err = rule(payload)\n        if err is not None:\n            errors.append(err)\n    return errors\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("auth/__init__.py"),
            StructuralCheck::Exists("auth/rules.py"),
            StructuralCheck::Exists("auth/validator.py"),
            StructuralCheck::Contains {
                path: "auth/rules.py",
                needle: "def check_password",
            },
            StructuralCheck::Contains {
                path: "auth/rules.py",
                needle: "def check_role",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from auth import validate_user\nerrs = validate_user({'email': 'bad', 'password': 'short', 'role': 'super'})\nassert len(errs) == 3\nassert validate_user({'email': 'a@b.io', 'password': 'secret99', 'role': 'admin'}) == []\n",
        },
        max_turns: 10,
    },

    // 6. Refactor: Modular Log Processing Pipeline
    EvalTask {
        id: "py_06_refactor_pipeline_stages",
        title: "Refactor monolithic log processor into composable stages in stages.py",
        language: Language::Python,
        category: TaskCategory::Refactor,
        prompt: "Refactor logs/stages.py, logs/pipeline.py, and logs/__init__.py: extract \
                 `parse_line(line)` (parsing `'LEVEL service: message'`), `filter_level(records, min_level)` \
                 (severity order DEBUG < INFO < WARN < ERROR), and `summarize_by_service(records)` \
                 into logs/stages.py, and wire `run_pipeline(lines, min_level)` in logs/pipeline.py.",
        files: &[
            WorkspaceFile {
                path: "logs/__init__.py",
                content: "from .pipeline import run_pipeline\n\n__all__ = ['run_pipeline']\n",
            },
            WorkspaceFile {
                path: "logs/stages.py",
                content: "# Extract parse_line, filter_level, summarize_by_service here\n",
            },
            WorkspaceFile {
                path: "logs/pipeline.py",
                content: "from typing import Dict, Iterable\n\ndef run_pipeline(lines: Iterable[str], min_level: str = 'INFO') -> Dict[str, int]:\n    _ = (lines, min_level)\n    return {}\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "logs/__init__.py",
                content: "from .pipeline import run_pipeline\nfrom .stages import filter_level, parse_line, summarize_by_service\n\n__all__ = ['parse_line', 'filter_level', 'summarize_by_service', 'run_pipeline']\n",
            },
            WorkspaceFile {
                path: "logs/stages.py",
                content: "from typing import Dict, Iterable, List, Optional\n\nSEVERITY = {'DEBUG': 10, 'INFO': 20, 'WARN': 30, 'ERROR': 40}\n\ndef parse_line(line: str) -> Optional[Dict[str, str]]:\n    stripped = line.strip()\n    if not stripped or ':' not in stripped:\n        return None\n    head, message = stripped.split(':', 1)\n    parts = head.strip().split()\n    if len(parts) != 2:\n        return None\n    level, service = parts[0].upper(), parts[1]\n    if level not in SEVERITY:\n        return None\n    return {'level': level, 'service': service, 'message': message.strip()}\n\ndef filter_level(records: Iterable[Dict[str, str]], min_level: str) -> List[Dict[str, str]]:\n    threshold = SEVERITY[min_level.upper()]\n    return [r for r in records if SEVERITY[r['level']] >= threshold]\n\ndef summarize_by_service(records: Iterable[Dict[str, str]]) -> Dict[str, int]:\n    counts: Dict[str, int] = {}\n    for rec in records:\n        svc = rec['service']\n        counts[svc] = counts.get(svc, 0) + 1\n    return counts\n",
            },
            WorkspaceFile {
                path: "logs/pipeline.py",
                content: "from typing import Dict, Iterable\nfrom .stages import filter_level, parse_line, summarize_by_service\n\ndef run_pipeline(lines: Iterable[str], min_level: str = 'INFO') -> Dict[str, int]:\n    parsed = [rec for line in lines if (rec := parse_line(line)) is not None]\n    filtered = filter_level(parsed, min_level)\n    return summarize_by_service(filtered)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("logs/__init__.py"),
            StructuralCheck::Exists("logs/stages.py"),
            StructuralCheck::Exists("logs/pipeline.py"),
            StructuralCheck::Contains {
                path: "logs/stages.py",
                needle: "def summarize_by_service",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from logs import parse_line, filter_level, summarize_by_service, run_pipeline\nsample = [\n    'DEBUG auth: token ok',\n    'INFO auth: login',\n    'WARN billing: retry',\n    'ERROR billing: timeout',\n    'malformed line',\n]\nassert parse_line('ERROR billing: timeout')['service'] == 'billing'\nassert run_pipeline(sample, min_level='WARN') == {'billing': 2}\nassert run_pipeline(sample, min_level='INFO') == {'auth': 1, 'billing': 2}\n",
        },
        max_turns: 10,
    },

    // 7. Refactor: Reusable RetryPolicy Helper
    EvalTask {
        id: "py_07_refactor_retry_decorator",
        title: "Extract RetryPolicy and with_retry helper from net client",
        language: Language::Python,
        category: TaskCategory::Refactor,
        prompt: "Refactor net/policy.py, net/client.py, and net/__init__.py: define `RetryPolicy` \
                 (with `max_attempts` and `retry_on: tuple[type[Exception], ...]`) and \
                 `with_retry(policy, fn)` returning `(result, attempts_used)` in net/policy.py, \
                 only retrying exceptions matching `retry_on`. Update `Client.fetch` in net/client.py \
                 to delegate to `with_retry`.",
        files: &[
            WorkspaceFile {
                path: "net/__init__.py",
                content: "from .client import Client\n\n__all__ = ['Client']\n",
            },
            WorkspaceFile {
                path: "net/policy.py",
                content: "# Extract RetryPolicy and with_retry here\n",
            },
            WorkspaceFile {
                path: "net/client.py",
                content: "from typing import Callable, TypeVar\n\nT = TypeVar('T')\n\nclass Client:\n    def fetch(self, fn: Callable[[], T]) -> T:\n        return fn()\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "net/__init__.py",
                content: "from .client import Client\nfrom .policy import RetryPolicy, with_retry\n\n__all__ = ['Client', 'RetryPolicy', 'with_retry']\n",
            },
            WorkspaceFile {
                path: "net/policy.py",
                content: "from dataclasses import dataclass\nfrom typing import Callable, Tuple, Type, TypeVar\n\nT = TypeVar('T')\n\n@dataclass(frozen=True)\nclass RetryPolicy:\n    max_attempts: int = 3\n    retry_on: Tuple[Type[Exception], ...] = (TimeoutError, ConnectionError)\n\ndef with_retry(policy: RetryPolicy, fn: Callable[[], T]) -> Tuple[T, int]:\n    attempts = max(1, policy.max_attempts)\n    for idx in range(1, attempts + 1):\n        try:\n            return fn(), idx\n        except policy.retry_on:\n            if idx == attempts:\n                raise\n    raise RuntimeError('unreachable')\n",
            },
            WorkspaceFile {
                path: "net/client.py",
                content: "from typing import Callable, Optional, Tuple, TypeVar\nfrom .policy import RetryPolicy, with_retry\n\nT = TypeVar('T')\n\nclass Client:\n    def __init__(self, policy: Optional[RetryPolicy] = None) -> None:\n        self.policy = policy or RetryPolicy()\n\n    def fetch(self, fn: Callable[[], T]) -> Tuple[T, int]:\n        return with_retry(self.policy, fn)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("net/__init__.py"),
            StructuralCheck::Exists("net/policy.py"),
            StructuralCheck::Exists("net/client.py"),
            StructuralCheck::Contains {
                path: "net/policy.py",
                needle: "def with_retry",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from net import Client, RetryPolicy\nstate = {'calls': 0}\ndef flaky():\n    state['calls'] += 1\n    if state['calls'] < 3:\n        raise TimeoutError('slow')\n    return 'ok'\nclient = Client(RetryPolicy(max_attempts=4, retry_on=(TimeoutError,)))\nval, attempts = client.fetch(flaky)\nassert (val, attempts) == ('ok', 3)\n\nnon_retry = {'calls': 0}\ndef fatal():\n    non_retry['calls'] += 1\n    raise ValueError('bad input')\ntry:\n    client.fetch(fatal)\n    raise AssertionError('should not catch ValueError')\nexcept ValueError:\n    assert non_retry['calls'] == 1\n",
        },
        max_turns: 10,
    },

    // 8. Feature: INI Parser with Section Inheritance
    EvalTask {
        id: "py_08_feature_ini_parser",
        title: "Add section inheritance, inline comment stripping, and typed getters to INI parser",
        language: Language::Python,
        category: TaskCategory::Feature,
        prompt: "Implement ini/lexer.py and ini/parser.py supporting `[child:parent]` section \
                 inheritance, inline `#` and `;` comment stripping, and `IniConfig.get_int` / \
                 `IniConfig.get_bool` (`true/1/yes` vs `false/0/no`, case-insensitive).",
        files: &[
            WorkspaceFile {
                path: "ini/__init__.py",
                content: "from .parser import IniConfig, parse_ini\n\n__all__ = ['IniConfig', 'parse_ini']\n",
            },
            WorkspaceFile {
                path: "ini/lexer.py",
                content: "def strip_comment(line: str) -> str:\n    return line.strip()\n",
            },
            WorkspaceFile {
                path: "ini/parser.py",
                content: "from typing import Dict\n\nclass IniConfig:\n    def __init__(self, sections: Dict[str, Dict[str, str]]) -> None:\n        self.sections = sections\n\n    def get(self, section: str, key: str) -> str:\n        return self.sections[section][key]\n\ndef parse_ini(_raw: str) -> IniConfig:\n    return IniConfig({})\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "ini/lexer.py",
                content: "def strip_comment(line: str) -> str:\n    for sep in ('#', ';'):\n        if sep in line:\n            line = line.split(sep, 1)[0]\n    return line.strip()\n",
            },
            WorkspaceFile {
                path: "ini/parser.py",
                content: "from typing import Dict\nfrom .lexer import strip_comment\n\nclass IniConfig:\n    def __init__(self, sections: Dict[str, Dict[str, str]]) -> None:\n        self.sections = sections\n\n    def get(self, section: str, key: str) -> str:\n        return self.sections[section][key]\n\n    def get_int(self, section: str, key: str) -> int:\n        return int(self.get(section, key))\n\n    def get_bool(self, section: str, key: str) -> bool:\n        val = self.get(section, key).strip().lower()\n        if val in ('true', '1', 'yes', 'on'):\n            return True\n        if val in ('false', '0', 'no', 'off'):\n            return False\n        raise ValueError(f'Invalid boolean value: {val}')\n\ndef parse_ini(raw: str) -> IniConfig:\n    sections: Dict[str, Dict[str, str]] = {}\n    current: str = ''\n    for raw_line in raw.splitlines():\n        line = strip_comment(raw_line)\n        if not line:\n            continue\n        if line.startswith('[') and line.endswith(']'):\n            header = line[1:-1].strip()\n            if ':' in header:\n                child, parent = [p.strip() for p in header.split(':', 1)]\n                sections[child] = dict(sections.get(parent, {}))\n                current = child\n            else:\n                sections.setdefault(header, {})\n                current = header\n        elif '=' in line and current:\n            k, v = line.split('=', 1)\n            sections[current][k.strip()] = v.strip()\n    return IniConfig(sections)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("ini/__init__.py"),
            StructuralCheck::Exists("ini/lexer.py"),
            StructuralCheck::Exists("ini/parser.py"),
            StructuralCheck::Contains {
                path: "ini/parser.py",
                needle: "def get_bool",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from ini import parse_ini\ndoc = '''\n[base]\nport = 8080 ; default port\ndebug = false\n[prod:base]\ndebug = no # prod override\nworkers = 4\n'''\ncfg = parse_ini(doc)\nassert cfg.get_int('prod', 'port') == 8080\nassert cfg.get_int('prod', 'workers') == 4\nassert cfg.get_bool('prod', 'debug') is False\n",
        },
        max_turns: 10,
    },

    // 9. Feature: Per-Tenant Sliding-Window Rate Limiter
    EvalTask {
        id: "py_09_feature_rate_window",
        title: "Implement per-tenant sliding-window rate limiter across window and quota modules",
        language: Language::Python,
        category: TaskCategory::Feature,
        prompt: "Implement `SlidingWindow` in limits/window.py and `QuotaManager` in \
                 limits/quota.py supporting `allow(tenant, now_s)` and `remaining(tenant, now_s)` \
                 where events older than or equal to `now_s - window_s` expire automatically.",
        files: &[
            WorkspaceFile {
                path: "limits/__init__.py",
                content: "from .quota import QuotaManager\n\n__all__ = ['QuotaManager']\n",
            },
            WorkspaceFile {
                path: "limits/window.py",
                content: "class SlidingWindow:\n    def __init__(self, limit: int, window_s: float) -> None:\n        self.limit = limit\n        self.window_s = window_s\n",
            },
            WorkspaceFile {
                path: "limits/quota.py",
                content: "from .window import SlidingWindow\n\nclass QuotaManager:\n    def __init__(self, limit: int, window_s: float) -> None:\n        self.limit = limit\n        self.window_s = window_s\n        self._windows = {}\n        _ = SlidingWindow\n\n    def allow(self, _tenant: str, _now_s: float) -> bool:\n        return False\n\n    def remaining(self, _tenant: str, _now_s: float) -> int:\n        return 0\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "limits/window.py",
                content: "from collections import deque\nfrom typing import Deque\n\nclass SlidingWindow:\n    def __init__(self, limit: int, window_s: float) -> None:\n        self.limit = limit\n        self.window_s = window_s\n        self._events: Deque[float] = deque()\n\n    def _prune(self, now_s: float) -> None:\n        cutoff = now_s - self.window_s\n        while self._events and self._events[0] <= cutoff:\n            self._events.popleft()\n\n    def allow(self, now_s: float) -> bool:\n        self._prune(now_s)\n        if len(self._events) >= self.limit:\n            return False\n        self._events.append(now_s)\n        return True\n\n    def remaining(self, now_s: float) -> int:\n        self._prune(now_s)\n        return max(0, self.limit - len(self._events))\n",
            },
            WorkspaceFile {
                path: "limits/quota.py",
                content: "from typing import Dict\nfrom .window import SlidingWindow\n\nclass QuotaManager:\n    def __init__(self, limit: int, window_s: float) -> None:\n        self.limit = limit\n        self.window_s = window_s\n        self._windows: Dict[str, SlidingWindow] = {}\n\n    def _for_tenant(self, tenant: str) -> SlidingWindow:\n        win = self._windows.get(tenant)\n        if win is None:\n            win = SlidingWindow(self.limit, self.window_s)\n            self._windows[tenant] = win\n        return win\n\n    def allow(self, tenant: str, now_s: float) -> bool:\n        return self._for_tenant(tenant).allow(now_s)\n\n    def remaining(self, tenant: str, now_s: float) -> int:\n        return self._for_tenant(tenant).remaining(now_s)\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("limits/__init__.py"),
            StructuralCheck::Exists("limits/window.py"),
            StructuralCheck::Exists("limits/quota.py"),
            StructuralCheck::Contains {
                path: "limits/window.py",
                needle: "def allow",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from limits import QuotaManager\nqm = QuotaManager(limit=2, window_s=10.0)\nassert qm.allow('t1', 1.0) is True\nassert qm.allow('t1', 5.0) is True\nassert qm.allow('t1', 6.0) is False\nassert qm.remaining('t1', 6.0) == 0\nassert qm.allow('t2', 6.0) is True\n# At t=11.0, event at 1.0 expires\nassert qm.remaining('t1', 11.0) == 1\nassert qm.allow('t1', 11.0) is True\n",
        },
        max_turns: 10,
    },

    // 10. Feature: Dijkstra Weighted Shortest Path
    EvalTask {
        id: "py_10_feature_graph_shortest_path",
        title: "Implement Dijkstra shortest path with negative-weight validation",
        language: Language::Python,
        category: TaskCategory::Feature,
        prompt: "Implement `WeightedGraph.add_edge(src, dst, weight)` (rejecting negative weights \
                 with `ValueError`) in routing/graph.py and `shortest_path(graph, start, goal)` \
                 in routing/dijkstra.py returning `(total_cost, [node, ...])` or raising `ValueError` \
                 if no path exists.",
        files: &[
            WorkspaceFile {
                path: "routing/__init__.py",
                content: "from .dijkstra import shortest_path\nfrom .graph import WeightedGraph\n\n__all__ = ['WeightedGraph', 'shortest_path']\n",
            },
            WorkspaceFile {
                path: "routing/graph.py",
                content: "from typing import Dict, List, Tuple\n\nclass WeightedGraph:\n    def __init__(self) -> None:\n        self.adj: Dict[str, List[Tuple[str, float]]] = {}\n\n    def add_edge(self, src: str, dst: str, weight: float) -> None:\n        self.adj.setdefault(src, []).append((dst, weight))\n        self.adj.setdefault(dst, [])\n",
            },
            WorkspaceFile {
                path: "routing/dijkstra.py",
                content: "from typing import List, Tuple\nfrom .graph import WeightedGraph\n\ndef shortest_path(_graph: WeightedGraph, _start: str, _goal: str) -> Tuple[float, List[str]]:\n    raise ValueError('not implemented')\n",
            },
        ],
        golden_patch: &[
            WorkspaceFile {
                path: "routing/graph.py",
                content: "from typing import Dict, List, Tuple\n\nclass WeightedGraph:\n    def __init__(self) -> None:\n        self.adj: Dict[str, List[Tuple[str, float]]] = {}\n\n    def add_edge(self, src: str, dst: str, weight: float) -> None:\n        if weight < 0:\n            raise ValueError('edge weight cannot be negative')\n        self.adj.setdefault(src, []).append((dst, float(weight)))\n        self.adj.setdefault(dst, [])\n",
            },
            WorkspaceFile {
                path: "routing/dijkstra.py",
                content: "import heapq\nfrom typing import Dict, List, Tuple\nfrom .graph import WeightedGraph\n\ndef shortest_path(graph: WeightedGraph, start: str, goal: str) -> Tuple[float, List[str]]:\n    if start not in graph.adj or goal not in graph.adj:\n        raise ValueError(f'unreachable path: {start} -> {goal}')\n    dist: Dict[str, float] = {start: 0.0}\n    prev: Dict[str, str] = {}\n    heap: List[Tuple[float, str]] = [(0.0, start)]\n\n    while heap:\n        cost, node = heapq.heappop(heap)\n        if cost > dist.get(node, float('inf')):\n            continue\n        if node == goal:\n            break\n        for nxt, weight in graph.adj.get(node, []):\n            cand = cost + weight\n            if cand < dist.get(nxt, float('inf')):\n                dist[nxt] = cand\n                prev[nxt] = node\n                heapq.heappush(heap, (cand, nxt))\n\n    if goal not in dist:\n        raise ValueError(f'no path from {start} to {goal}')\n    path = [goal]\n    cur = goal\n    while cur != start:\n        cur = prev[cur]\n        path.append(cur)\n    path.reverse()\n    return dist[goal], path\n",
            },
        ],
        structural_checks: &[
            StructuralCheck::Exists("routing/__init__.py"),
            StructuralCheck::Exists("routing/graph.py"),
            StructuralCheck::Exists("routing/dijkstra.py"),
            StructuralCheck::Contains {
                path: "routing/dijkstra.py",
                needle: "heapq",
            },
        ],
        runtime_grader: RuntimeGrader::PythonUnittest {
            test_file: "_eval_verify.py",
            test_script: "from routing import WeightedGraph, shortest_path\ng = WeightedGraph()\ng.add_edge('a', 'b', 4)\ng.add_edge('a', 'c', 1)\ng.add_edge('c', 'b', 2)\ng.add_edge('b', 'd', 1)\ng.add_edge('x', 'y', 1)\ncost, path = shortest_path(g, 'a', 'd')\nassert cost == 4.0 and path == ['a', 'c', 'b', 'd']\ntry:\n    g.add_edge('a', 'z', -1)\n    raise AssertionError('expected ValueError for negative weight')\nexcept ValueError:\n    pass\ntry:\n    shortest_path(g, 'a', 'y')\n    raise AssertionError('expected ValueError for unreachable node')\nexcept ValueError:\n    pass\n",
        },
        max_turns: 10,
    },
];
