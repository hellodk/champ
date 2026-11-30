/**
 * SecretScanner: detects and redacts common secret patterns before content
 * is sent to an LLM. This is a defense-in-depth measure — users are still
 * expected to keep secrets out of the workspace.
 */

export interface ScanResult {
  hasSecrets: boolean;
  redacted: string;
  secretCount: number;
}

interface SecretPattern {
  name: string;
  pattern: RegExp;
}

/**
 * Patterns ordered from most specific to most general so that we redact
 * the narrowest match first. Each pattern's match is replaced with
 * `[REDACTED]`.
 */
const SECRET_PATTERNS: SecretPattern[] = [
  // PEM private keys: match the BEGIN marker and any following content.
  // Matching just the marker avoids dependence on whether the full key
  // footer is present.
  {
    name: "private_key",
    pattern:
      /-----BEGIN [A-Z ]*PRIVATE KEY-----(?:[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----)?/g,
  },
  // AWS access keys
  { name: "aws_access_key", pattern: /\bAKIA[0-9A-Z]{16}\b/g },
  // Anthropic API keys. The official format is sk-ant-apiNN-XXXX, but we
  // also catch test fixtures like sk-ant-api-xxx using a loose variant.
  { name: "anthropic_key", pattern: /\bsk-ant-api[\w-]+/g },
  // OpenAI API keys (official and test fixtures - requires at least 12 chars in key body to avoid false positives on random tokens)
  { name: "openai_key", pattern: /\bsk-(?:proj-)?[A-Za-z0-9_-]{12,}\b/g },
  // GitHub personal access / app / refresh tokens
  {
    name: "github_token",
    pattern: /\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{3,}\b/g,
  },
  // Google API keys
  { name: "google_api_key", pattern: /\bAIza[0-9A-Za-z_-]{35}\b/g },
  // Slack tokens
  { name: "slack_token", pattern: /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/g },
  // Bearer tokens in headers / configs
  {
    name: "bearer_token",
    pattern: /\bBearer\s+[A-Za-z0-9_\-\.]{15,}\b/g,
  },
  // JSON secret key-value assignments: "apiKey": "...", "password": "..."
  {
    name: "json_secret",
    pattern:
      /(?<=(?:["'](?:password|passwd|pwd|api[_-]?key|apikey|secret|secret[_-]?key|access[_-]?token|auth[_-]?token|private[_-]?key)["']\s*:\s*["']))[^"'\r\n]{4,}(?=["'])/gim,
  },
  // Password-style env var assignments. Matches PASSWORD=, DB_PASSWORD=,
  // etc. We use a non-alphabetic character boundary rather than \b because
  // underscores (common in env var names) are considered word characters.
  {
    name: "password_env",
    pattern:
      /(?<=(?:^|[^a-zA-Z])(?:password|passwd|pwd)\s*[:=]\s*["']?)[^\s"'`]{3,}/gim,
  },
  // Generic API key / token assignments
  {
    name: "api_key_env",
    pattern:
      /(?<=(?:^|[^a-zA-Z])(?:api[_-]?key|apikey|secret[_-]?key|access[_-]?token|auth[_-]?token|token|secret)\s*[:=]\s*["']?)[^\s"'`]{6,}/gim,
  },
];

/** Calculate Shannon entropy of a string to detect high-entropy keys. */
function calculateShannonEntropy(str: string): number {
  const len = str.length;
  if (len === 0) return 0;
  const frequencies = new Map<string, number>();
  for (let i = 0; i < len; i++) {
    const c = str[i];
    frequencies.set(c, (frequencies.get(c) ?? 0) + 1);
  }
  let entropy = 0;
  for (const count of frequencies.values()) {
    const p = count / len;
    entropy -= p * Math.log2(p);
  }
  return entropy;
}

export class SecretScanner {
  /**
   * Scan text for secrets and return a redacted version.
   */
  scan(text: string): ScanResult {
    let redacted = text;
    let secretCount = 0;

    for (const { pattern } of SECRET_PATTERNS) {
      // Reset lastIndex for global regex between calls.
      pattern.lastIndex = 0;
      const matches = redacted.match(pattern);
      if (matches) {
        secretCount += matches.length;
        redacted = redacted.replace(pattern, "[REDACTED]");
      }
    }

    // High-entropy token detection (32-512 char base64/hex/alphanumeric tokens)
    const highEntropyCandidateRegex = /\b[A-Za-z0-9+/_-]{32,512}\b/g;
    redacted = redacted.replace(highEntropyCandidateRegex, (match) => {
      // Skip pure lowercase hex (often git commit hashes or UUIDs) unless extremely long
      if (/^[0-9a-f]{40}$/.test(match)) return match;
      if (calculateShannonEntropy(match) >= 4.5) {
        secretCount++;
        return "[REDACTED]";
      }
      return match;
    });

    return {
      hasSecrets: secretCount > 0,
      redacted,
      secretCount,
    };
  }
}
