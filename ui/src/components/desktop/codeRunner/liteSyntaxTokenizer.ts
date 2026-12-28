export type CodeLanguage = "python" | "javascript";
export type CodeTokenKind = "plain" | "keyword" | "string" | "comment" | "number" | "fn";
export interface CodeToken { kind: CodeTokenKind; text: string; }

export const CODE_RUNNER_MAX_HIGHLIGHT_LINES = 2000;
export const CODE_RUNNER_MAX_HIGHLIGHT_BYTES = 128 * 1024;

const PY_KW = new Set([
  "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
  "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
  "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
  "try", "while", "with", "yield",
]);

const JS_KW = new Set([
  "async", "await", "break", "case", "catch", "class", "const", "continue", "default",
  "delete", "do", "else", "export", "extends", "false", "finally", "for", "from", "function",
  "if", "import", "in", "instanceof", "let", "new", "null", "of", "return", "static", "super",
  "switch", "this", "throw", "true", "try", "typeof", "undefined", "var", "void", "while", "yield",
]);

const PY_BUILTINS = new Set([
  "abs", "all", "any", "bool", "dict", "enumerate", "filter", "float", "int", "isinstance",
  "len", "list", "map", "max", "min", "open", "print", "range", "round", "set", "sorted",
  "str", "sum", "tuple", "type", "zip",
]);

export function shouldDegradeToPlainText(code: string): boolean {
  if (code.length > CODE_RUNNER_MAX_HIGHLIGHT_BYTES) return true;
  let lines = 1;
  for (let i = 0; i < code.length; i += 1) {
    if (code.charCodeAt(i) === 10 && ++lines > CODE_RUNNER_MAX_HIGHLIGHT_LINES) return true;
  }
  return false;
}

function pushToken(tokens: CodeToken[], kind: CodeTokenKind, text: string): void {
  if (!text) return;
  const last = tokens[tokens.length - 1];
  if (last && last.kind === kind) last.text += text;
  else tokens.push({ kind, text });
}

function scanQuoted(line: string, start: number, quote: string): { end: number; closed: boolean } {
  let j = start;
  while (j < line.length) {
    if (line[j] === "\\") { j += 2; continue; }
    if (line[j] === quote) return { end: j + 1, closed: true };
    j += 1;
  }
  return { end: line.length, closed: false };
}

type MultiLineState =
  | { kind: "none" }
  | { kind: "py_triple"; quote: '"""' | "'''" }
  | { kind: "js_block_comment" }
  | { kind: "js_template" };

export function tokenizeCodeLines(code: string, language: CodeLanguage): CodeToken[][] {
  const rawLines = code.split("\n");
  if (shouldDegradeToPlainText(code)) {
    return rawLines.map((line) => (line ? [{ kind: "plain", text: line }] : []));
  }

  const keywords = language === "python" ? PY_KW : JS_KW;
  let state: MultiLineState = { kind: "none" };
  const result: CodeToken[][] = [];

  for (const line of rawLines) {
    const tokens: CodeToken[] = [];
    const len = line.length;
    let i = 0;

    while (i < len) {
      if (state.kind === "py_triple") {
        const close = line.indexOf(state.quote, i);
        if (close === -1) { pushToken(tokens, "string", line.slice(i)); break; }
        pushToken(tokens, "string", line.slice(i, close + 3));
        i = close + 3;
        state = { kind: "none" };
        continue;
      }
      if (state.kind === "js_block_comment") {
        const close = line.indexOf("*/", i);
        if (close === -1) { pushToken(tokens, "comment", line.slice(i)); break; }
        pushToken(tokens, "comment", line.slice(i, close + 2));
        i = close + 2;
        state = { kind: "none" };
        continue;
      }
      if (state.kind === "js_template") {
        const scanned = scanQuoted(line, i, "`");
        pushToken(tokens, "string", line.slice(i, scanned.end));
        i = scanned.end;
        if (scanned.closed) state = { kind: "none" };
        continue;
      }

      const ch = line[i];
      if ((language === "python" && ch === "#") || (language === "javascript" && ch === "/" && line[i + 1] === "/")) {
        pushToken(tokens, "comment", line.slice(i));
        break;
      }
      if (language === "javascript" && ch === "/" && line[i + 1] === "*") {
        const close = line.indexOf("*/", i + 2);
        if (close === -1) { pushToken(tokens, "comment", line.slice(i)); state = { kind: "js_block_comment" }; break; }
        pushToken(tokens, "comment", line.slice(i, close + 2));
        i = close + 2;
        continue;
      }

      // Python string prefix (r/f/b/u) or direct string start
      let strStart = i;
      if (language === "python" && /^[rRfFbBuU]$/.test(ch)) {
        let p = i + 1;
        if (p < len && /^[rRfFbB]$/.test(line[p])) p += 1;
        if (p < len && (line[p] === '"' || line[p] === "'")) strStart = p;
      }
      const q = line[strStart];
      if ((strStart > i || ch === '"' || ch === "'" || (language === "javascript" && ch === "`")) && (q === '"' || q === "'" || q === "`")) {
        if (language === "python" && (q === '"' || q === "'") && line[strStart + 1] === q && line[strStart + 2] === q) {
          const triple = (q + q + q) as '"""' | "'''";
          const close = line.indexOf(triple, strStart + 3);
          if (close === -1) { pushToken(tokens, "string", line.slice(i)); state = { kind: "py_triple", quote: triple }; break; }
          pushToken(tokens, "string", line.slice(i, close + 3));
          i = close + 3;
          continue;
        }
        const scanned = scanQuoted(line, strStart + 1, q);
        pushToken(tokens, "string", line.slice(i, scanned.end));
        i = scanned.end;
        if (language === "javascript" && q === "`" && !scanned.closed) state = { kind: "js_template" };
        continue;
      }

      if (/[0-9]/.test(ch) || (ch === "." && i + 1 < len && /[0-9]/.test(line[i + 1]))) {
        let j = i + 1;
        while (j < len && /[0-9A-Fa-fxXoObBeE._+-]/.test(line[j])) {
          if ((line[j] === "+" || line[j] === "-") && line[j - 1] !== "e" && line[j - 1] !== "E") break;
          j += 1;
        }
        pushToken(tokens, "number", line.slice(i, j));
        i = j;
        continue;
      }

      if (/[A-Za-z_$]/.test(ch)) {
        let j = i + 1;
        while (j < len && /[A-Za-z0-9_$]/.test(line[j])) j += 1;
        const word = line.slice(i, j);
        const kind: CodeTokenKind = keywords.has(word)
          ? "keyword"
          : (j < len && line[j] === "(") || (language === "python" && PY_BUILTINS.has(word))
            ? "fn"
            : "plain";
        pushToken(tokens, kind, word);
        i = j;
        continue;
      }

      pushToken(tokens, "plain", ch);
      i += 1;
    }
    result.push(tokens);
  }
  return result;
}

const TRACEBACK_FILE_LINE_RE = /File\s+"([^"]+)",\s+line\s+(\d+)/g;

function isNonUserPythonFrame(filePath: string): boolean {
  const norm = filePath.replace(/\\/g, "/");
  const lower = norm.toLowerCase();
  if (lower.includes("_eostage_runner.py")) return true;
  if (lower.includes("site-packages") || lower.includes("dist-packages")) return true;
  if (lower.includes("/lib/python") || filePath.includes("\\Lib\\") || /\/python[^/]*\/lib\//i.test(norm)) return true;
  if (norm.startsWith("<frozen ") || norm === "<string>" || norm === "<stdin>") return true;
  return false;
}

/** Extracts the latest user-script 1-based line number from Python stderr tracebacks. */
export function parsePythonTracebackLine(stderr: string, expectedScriptPath?: string): number | null {
  if (!stderr) return null;
  const expectedNorm = expectedScriptPath ? expectedScriptPath.replace(/\\/g, "/") : "";
  const expectedBase = expectedNorm ? expectedNorm.split("/").pop() ?? "" : "";
  let lastExpected: number | null = null;
  let lastUserScript: number | null = null;
  TRACEBACK_FILE_LINE_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = TRACEBACK_FILE_LINE_RE.exec(stderr)) !== null) {
    const filePath = match[1] ?? "";
    const lineNum = Number.parseInt(match[2] ?? "", 10);
    if (!Number.isFinite(lineNum) || lineNum <= 0) continue;
    const norm = filePath.replace(/\\/g, "/");
    if (norm.toLowerCase().includes("_eostage_runner.py")) continue;
    if (
      (expectedBase && (norm === expectedNorm || norm.endsWith(`/${expectedBase}`))) ||
      norm === "user_script.py" || norm.endsWith("/user_script.py") ||
      norm === "user_gee_script.py" || norm.endsWith("/user_gee_script.py")
    ) {
      lastExpected = lineNum;
      continue;
    }
    if (!isNonUserPythonFrame(filePath)) {
      lastUserScript = lineNum;
    }
  }
  return lastExpected ?? lastUserScript;
}
