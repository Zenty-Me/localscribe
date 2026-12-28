import type { NoteActionItem } from "@/types/protocol";

export interface OutlineHeading {
  id: string;
  level: number;
  text: string;
}

export interface RenderedMarkdown {
  html: string;
  outline: OutlineHeading[];
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function parseStrictTimestampMs(raw: string): number | null {
  const trimmed = raw.trim();
  const mmss = trimmed.match(/^(\d{1,3}):([0-5]\d)$/);
  if (mmss) {
    return (Number.parseInt(mmss[1], 10) * 60 + Number.parseInt(mmss[2], 10)) * 1000;
  }
  const hhmmss = trimmed.match(/^(\d{1,2}):([0-5]\d):([0-5]\d)$/);
  if (hhmmss) {
    return (
      (Number.parseInt(hhmmss[1], 10) * 3600 +
        Number.parseInt(hhmmss[2], 10) * 60 +
        Number.parseInt(hhmmss[3], 10)) * 1000
    );
  }
  return null;
}

export function resolveAssetUrl(rawUrl: string): string {
  const trimmed = rawUrl.trim();
  if (trimmed.startsWith("localscribe-asset://")) {
    const rest = trimmed.slice("localscribe-asset://".length).replace(/^\/+/, "");
    return `http://localscribe-asset.localhost/${rest}`;
  }
  return trimmed;
}

function isSafeImageUrl(url: string): boolean {
  const trimmed = url.trim().toLowerCase();
  return (
    trimmed.startsWith("localscribe-asset://") ||
    trimmed.startsWith("http://localscribe-asset.localhost/") ||
    trimmed.startsWith("https://") ||
    trimmed.startsWith("http://") ||
    trimmed.startsWith("data:image/")
  );
}

function formatInline(raw: string): string {
  const codeSlots: string[] = [];
  let text = escapeHtml(raw);

  // Protect inline code spans first so markers inside code aren't formatted.
  text = text.replace(/`([^`\n]+)`/g, (_m, code: string) => {
    const idx = codeSlots.length;
    codeSlots.push(`<code class="md-inline-code">${code}</code>`);
    return `\u0000CODE${idx}\u0000`;
  });

  // Interactive [mm:ss] or [hh:mm:ss] timestamp pills that jump straight to transcript.
  text = text.replace(/\[(\d{1,3}:\d{2}(?::\d{2})?)\]/g, (full, ts: string) => {
    const ms = parseStrictTimestampMs(ts);
    if (ms === null) return full;
    return `<button type="button" class="md-ts-pill num" data-ts-ms="${ms}" title="跳转到原文 ${ts}">${ts}</button>`;
  });

  // Safe links (https:// or http:// only).
  text = text.replace(
    /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
    '<a class="md-link" href="$2" target="_blank" rel="noopener noreferrer">$1</a>',
  );

  // Bold, italic, strikethrough.
  text = text.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>");
  text = text.replace(/~~([^~\n]+)~~/g, "<del>$1</del>");
  text = text.replace(/(^|[^*])\*([^*\n]+)\*(?!\*)/g, "$1<em>$2</em>");

  // Restore inline code spans.
  text = text.replace(/\u0000CODE(\d+)\u0000/g, (_m, idxStr: string) => {
    return codeSlots[Number.parseInt(idxStr, 10)] ?? "";
  });
  return text;
}

function isEscapedAt(text: string, index: number): boolean {
  let backslashes = 0;
  for (let i = index - 1; i >= 0 && text[i] === "\\"; i -= 1) backslashes += 1;
  return backslashes % 2 === 1;
}

function splitTableRow(line: string): string[] {
  let content = line.trim();
  if (content.startsWith("|")) content = content.slice(1);
  if (content.endsWith("|") && !isEscapedAt(content, content.length - 1)) {
    content = content.slice(0, -1);
  }
  const cells: string[] = [];
  let current = "";
  for (let idx = 0; idx < content.length; idx += 1) {
    const ch = content[idx];
    if (ch === "\\" && idx + 1 < content.length) {
      const next = content[idx + 1];
      current += next === "|" ? "|" : `\\${next}`;
      idx += 1;
      continue;
    }
    if (ch === "|") {
      cells.push(current.trim());
      current = "";
      continue;
    }
    current += ch;
  }
  cells.push(current.trim());
  return cells;
}

function isTableSeparator(line: string): boolean {
  if (!line.includes("|")) return false;
  const cells = splitTableRow(line);
  return cells.length >= 2 && cells.every((c) => /^:?-{3,}:?$/.test(c.trim()));
}

type TableAlign = "left" | "center" | "right" | null;

function parseTableAlignments(line: string): TableAlign[] {
  return splitTableRow(line).map((cell) => {
    const t = cell.trim();
    const left = t.startsWith(":");
    const right = t.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    if (left) return "left";
    return null;
  });
}

function isNumericCell(raw: string): boolean {
  const text = raw
    .trim()
    .replace(/^(\*\*|__|\*|_|`)+/, "")
    .replace(/(\*\*|__|\*|_|`)+$/, "")
    .trim();
  if (!text) return false;
  return /^[+-]?[¥￥$€£]?\s*(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?\s*%?$/.test(text);
}

const CJK_BOUNDARY = /[\u2E80-\u9FFF\uF900-\uFAFF\uFF00-\uFFEF]/;

function joinSoftLines(lines: string[]): string {
  let result = "";
  for (const raw of lines) {
    const part = raw.trim();
    if (!part) continue;
    if (!result) {
      result = part;
      continue;
    }
    const prev = result[result.length - 1];
    const next = part[0];
    const needsSpace = !CJK_BOUNDARY.test(prev) && !CJK_BOUNDARY.test(next);
    result += needsSpace ? ` ${part}` : part;
  }
  return result;
}

interface ParsedListEntry {
  indent: number;
  ordered: boolean;
  lines: string[];
  task: { checked: boolean; index: number } | null;
}

function parseListEntries(
  lines: string[],
  start: number,
  taskIndexStart: number,
): { entries: ParsedListEntry[]; nextIndex: number; nextTaskIndex: number } {
  const entries: ParsedListEntry[] = [];
  let i = start;
  let taskIndex = taskIndexStart;
  while (i < lines.length) {
    const itemMatch = lines[i].match(/^(\s*)([-*+]|\d+\.)\s+(.*)$/);
    if (!itemMatch) break;
    const indent = itemMatch[1].replace(/\t/g, "    ").length;
    const ordered = /^\d+\.$/.test(itemMatch[2]);
    let firstText = itemMatch[3];
    let task: ParsedListEntry["task"] = null;
    if (!ordered) {
      const taskMatch = firstText.match(/^\[([ xX])\]\s+(.*)$/);
      if (taskMatch) {
        task = { checked: taskMatch[1].toLowerCase() === "x", index: taskIndex++ };
        firstText = taskMatch[2];
      }
    }
    const entry: ParsedListEntry = { indent, ordered, lines: [firstText], task };
    i += 1;
    while (i < lines.length) {
      const next = lines[i];
      if (!next.trim()) break;
      if (/^(\s*)([-*+]|\d+\.)\s+/.test(next)) break;
      const leading = next.match(/^\s*/)?.[0] ?? "";
      if (leading.replace(/\t/g, "    ").length >= 2) {
        entry.lines.push(next.trim());
        i += 1;
        continue;
      }
      break;
    }
    entries.push(entry);
  }
  return { entries, nextIndex: i, nextTaskIndex: taskIndex };
}

function renderListEntries(
  entries: ParsedListEntry[],
  start: number,
  indent: number,
): { html: string; next: number } {
  const first = entries[start];
  const tag = first.ordered ? "ol" : "ul";
  const className = first.ordered ? "md-list md-olist" : "md-list";
  const items: string[] = [];
  let idx = start;
  while (
    idx < entries.length &&
    entries[idx].indent === indent &&
    entries[idx].ordered === first.ordered
  ) {
    const entry = entries[idx];
    const content = formatInline(joinSoftLines(entry.lines));
    let itemHtml: string;
    if (entry.task) {
      const { checked, index } = entry.task;
      itemHtml = `<li class="md-task-item${checked ? " is-done" : ""}"><label class="md-task-label"><input type="checkbox" class="md-task-check" data-task-index="${index}" ${checked ? "checked" : ""} /><span>${content}</span></label>`;
    } else {
      itemHtml = `<li>${content}`;
    }
    idx += 1;
    while (idx < entries.length && entries[idx].indent > indent) {
      const childIndent = entries[idx].indent;
      const child = renderListEntries(entries, idx, childIndent);
      itemHtml += child.html;
      idx = child.next;
    }
    itemHtml += "</li>";
    items.push(itemHtml);
  }
  return { html: `<${tag} class="${className}">${items.join("")}</${tag}>`, next: idx };
}

function renderListBlock(entries: ParsedListEntry[]): string {
  const parts: string[] = [];
  let idx = 0;
  while (idx < entries.length) {
    const result = renderListEntries(entries, idx, entries[idx].indent);
    parts.push(result.html);
    if (result.next <= idx) break;
    idx = result.next;
  }
  return parts.join("");
}

/**
 * Pure, XSS-safe GFM Markdown renderer with heading outline extraction,
 * clickable `[mm:ss]` timestamp jump pills, and interactive `- [ ]` checkboxes.
 */
export function renderMarkdown(source: string): RenderedMarkdown {
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const outline: OutlineHeading[] = [];
  const html: string[] = [];

  let i = 0;
  let headingCounter = 0;
  let taskIndex = 0;
  let mermaidCounter = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // Ignore internal HTML comments (e.g. unmaterialized FRAME/IMAGE placeholders during streaming)
    if (trimmed.startsWith("<!--") && trimmed.endsWith("-->")) {
      i += 1;
      continue;
    }

    // Standalone image figure: ![caption](url) — allow nested brackets like [01:23] in caption
    const imgMatch = trimmed.match(/^!\[(.*)\]\(([^)\s]+)\)$/);
    if (imgMatch && isSafeImageUrl(imgMatch[2])) {
      const altRaw = imgMatch[1].trim();
      const resolvedSrc = escapeHtml(resolveAssetUrl(imgMatch[2]));
      const altSafe = escapeHtml(altRaw || "笔记配图");
      const captionHtml = altRaw ? `<figcaption class="md-figcaption">${formatInline(altRaw)}</figcaption>` : "";
      html.push(
        `<figure class="md-figure"><div class="md-figure-media is-loading"><button type="button" class="md-img-trigger" data-zoom-src="${resolvedSrc}" data-zoom-alt="${altSafe}" aria-label="放大查看图片"><img class="md-img" src="${resolvedSrc}" alt="${altSafe}" data-original-src="${resolvedSrc}" loading="lazy" /></button><div class="md-img-failed" hidden><span>图片加载失败</span><button type="button" class="btn btn-ghost btn-small md-img-retry" data-img-retry="true">重试</button></div></div>${captionHtml}</figure>`,
      );
      i += 1;
      continue;
    }

    // Fenced code block (with dedicated Mermaid diagram block)
    const fenceMatch = trimmed.match(/^```([\w+-]*)/);
    if (fenceMatch) {
      const lang = (fenceMatch[1] ?? "").toLowerCase();
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trim().startsWith("```")) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1;
      const joined = codeLines.join("\n");
      if (lang === "mermaid") {
        const mId = `md-mermaid-${++mermaidCounter}`;
        const encoded = encodeURIComponent(joined);
        html.push(
          `<div class="md-mermaid-card" data-mermaid-id="${mId}" data-state="loading"><div class="md-mermaid-head"><span class="md-mermaid-title">结构化矢量图</span><div class="md-mermaid-tools"><button type="button" class="md-mermaid-btn" data-mermaid-export="${mId}" disabled>保存 SVG</button><button type="button" class="md-mermaid-btn" data-mermaid-copy="${encoded}">复制源码</button></div></div><div class="md-mermaid-status" data-mermaid-status>正在绘图…</div><div class="md-mermaid-error" data-mermaid-error hidden>图表语法有误，可复制源码或切到源码修正</div><div class="md-mermaid-canvas" data-mermaid-code="${encoded}"><pre class="md-pre"><code>${escapeHtml(joined)}</code></pre></div></div>`,
        );
      } else {
        const langTag = lang ? `<span class="md-code-lang">${escapeHtml(lang)}</span>` : "";
        html.push(
          `<div class="md-code-wrap">${langTag}<pre class="md-pre"><code>${escapeHtml(joined)}</code></pre></div>`,
        );
      }
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      html.push('<hr class="md-hr" />');
      i += 1;
      continue;
    }

    // ATX Heading (# .. ######)
    const headingMatch = trimmed.match(/^(#{1,6})\s+(.+)$/);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const clampedLevel = Math.min(level, 4);
      const rawHeading = headingMatch[2].trim();
      const plainHeading = rawHeading
        .replace(/\[(\d{1,3}:\d{2}(?::\d{2})?)\]/g, "")
        .replace(/[*_`~]/g, "")
        .trim();
      const id = `note-h-${++headingCounter}`;
      if (level >= 2 && level <= 3 && plainHeading) {
        outline.push({ id, level, text: plainHeading });
      }
      html.push(
        `<h${level} id="${id}" class="md-h md-h${clampedLevel}">${formatInline(rawHeading)}</h${level}>`,
      );
      i += 1;
      continue;
    }

    // GFM Table
    if (trimmed.includes("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      const headers = splitTableRow(trimmed);
      const alignments = parseTableAlignments(lines[i + 1]);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].trim().includes("|") && lines[i].trim().length > 0) {
        rows.push(splitTableRow(lines[i]));
        i += 1;
      }
      const numericCols = headers.map((_h, idx) => {
        const values = rows.map((r) => r[idx] ?? "").filter((v) => v.trim() !== "");
        return values.length > 0 && values.every(isNumericCell);
      });
      const cellAttrs = (idx: number): string => {
        const classes: string[] = [];
        if (numericCols[idx]) classes.push("md-col-num");
        const align = alignments[idx] ?? (numericCols[idx] ? "right" : null);
        if (align) classes.push(`md-align-${align}`);
        return classes.length > 0 ? ` class="${classes.join(" ")}"` : "";
      };
      const th = headers.map((h, idx) => `<th${cellAttrs(idx)}>${formatInline(h)}</th>`).join("");
      const tb = rows
        .map(
          (r) =>
            `<tr>${headers.map((_h, idx) => `<td${cellAttrs(idx)}>${formatInline(r[idx] ?? "")}</td>`).join("")}</tr>`,
        )
        .join("");
      html.push(
        `<div class="md-table-wrap"><table class="md-table"><thead><tr>${th}</tr></thead><tbody>${tb}</tbody></table></div>`,
      );
      continue;
    }

    // Blockquote
    if (trimmed.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length) {
        const qTrim = lines[i].trim();
        if (qTrim.startsWith(">")) {
          quoteLines.push(qTrim.replace(/^>\s?/, ""));
          i += 1;
          continue;
        }
        if (qTrim === "") {
          let lookahead = i + 1;
          while (lookahead < lines.length && lines[lookahead].trim() === "") lookahead += 1;
          if (lookahead < lines.length && lines[lookahead].trim().startsWith(">")) {
            quoteLines.push("");
            i = lookahead;
            continue;
          }
        }
        break;
      }
      const paragraphs: string[][] = [];
      let current: string[] = [];
      for (const q of quoteLines) {
        if (!q.trim()) {
          if (current.length > 0) {
            paragraphs.push(current);
            current = [];
          }
          continue;
        }
        current.push(q);
      }
      if (current.length > 0) paragraphs.push(current);
      const body = paragraphs
        .map((p) => `<p>${formatInline(joinSoftLines(p))}</p>`)
        .join("");
      html.push(`<blockquote class="md-quote">${body}</blockquote>`);
      continue;
    }

    // Unordered, ordered, nested or task list
    if (/^\s*([-*+]|\d+\.)\s+/.test(line)) {
      const parsed = parseListEntries(lines, i, taskIndex);
      if (parsed.entries.length > 0) {
        taskIndex = parsed.nextTaskIndex;
        html.push(renderListBlock(parsed.entries));
        i = parsed.nextIndex;
        continue;
      }
    }

    // Paragraph (accumulate consecutive plain lines; always consume at least one line)
    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i].trim();
      if (!cur) break;
      if (
        paraLines.length > 0 &&
        (/^(#{1,6})\s+/.test(cur) ||
          cur.startsWith("```") ||
          cur.startsWith(">") ||
          cur.startsWith("<!--") ||
          /^!\[.*\]\([^)\s]+\)$/.test(cur) ||
          /^[-*+]\s+/.test(cur) ||
          /^\d+\.\s+/.test(cur) ||
          /^(-{3,}|\*{3,}|_{3,})$/.test(cur) ||
          (cur.includes("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1])))
      ) {
        break;
      }
      paraLines.push(cur);
      i += 1;
    }
    if (paraLines.length > 0) {
      html.push(`<p class="md-p">${paraLines.map((p) => formatInline(p)).join("<br />")}</p>`);
    } else {
      i += 1;
    }
  }

  return { html: html.join("\n"), outline };
}

/**
 * Set the N-th GFM task checkbox (`- [ ]` / `- [x]`) to an explicit state.
 */
export function setMarkdownTask(
  markdown: string,
  targetIndex: number,
  targetDone: boolean,
): string {
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  let idx = 0;
  let inFence = false;
  for (let i = 0; i < lines.length; i += 1) {
    if (/^\s*```/.test(lines[i])) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const match = lines[i].match(/^(\s*[-*+]\s+\[)([ xX])(\]\s+.*)$/);
    if (!match) continue;
    if (idx === targetIndex) {
      lines[i] = `${match[1]}${targetDone ? "x" : " "}${match[3]}`;
      break;
    }
    idx += 1;
  }
  return lines.join("\n");
}

/**
 * Toggle the N-th GFM task checkbox (`- [ ]` / `- [x]`) in a Markdown document.
 */
export function toggleMarkdownTask(markdown: string, targetIndex: number): string {
  const task = extractMarkdownTasks(markdown)[targetIndex];
  if (!task) return markdown.replace(/\r\n/g, "\n");
  return setMarkdownTask(markdown, targetIndex, !task.done);
}

export interface MarkdownTask {
  text: string;
  done: boolean;
  timestampMs: number | null;
  firstLineText: string;
  plainText: string;
  plainFirstLineText: string;
}

export function stripInlineEmphasis(text: string): string {
  let current = text;
  for (let pass = 0; pass < 5; pass += 1) {
    const next = current
      .replace(/\*\*\*([^*]+)\*\*\*/g, "$1")
      .replace(/\*\*([^*]+)\*\*/g, "$1")
      .replace(/__([^_]+)__/g, "$1")
      .replace(/~~([^~]+)~~/g, "$1")
      .replace(/`([^`]+)`/g, "$1")
      .replace(/\*([^*]+)\*/g, "$1");
    if (next === current) return current;
    current = next;
  }
  return current;
}

function parseTaskText(rawText: string): { text: string; timestampMs: number | null } {
  let timestampMs: number | null = null;
  const text = rawText
    .replace(/\[(\d{1,3}:\d{2}(?::\d{2})?)\]/g, (full, ts: string) => {
      const parsed = parseStrictTimestampMs(ts);
      if (parsed === null) return full;
      if (timestampMs === null) timestampMs = parsed;
      return "";
    })
    .replace(/\s+/g, " ")
    .trim();
  return { text, timestampMs };
}

export function extractMarkdownTasks(markdown: string): MarkdownTask[] {
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  const tasks: MarkdownTask[] = [];
  let inFence = false;
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.trim().startsWith("```")) {
      inFence = !inFence;
      i += 1;
      continue;
    }
    if (inFence) {
      i += 1;
      continue;
    }
    const item = line.match(/^(\s*)([-*+]|\d+\.)\s+(.*)$/);
    if (!item) {
      i += 1;
      continue;
    }
    const ordered = /^\d+\.$/.test(item[2]);
    if (ordered) {
      i += 1;
      continue;
    }
    const task = item[3].match(/^\[([ xX])\]\s+(.*)$/);
    if (!task) {
      i += 1;
      continue;
    }
    const parts = [task[2]];
    let j = i + 1;
    while (j < lines.length) {
      const next = lines[j];
      if (!next.trim()) break;
      if (/^(\s*)([-*+]|\d+\.)\s+/.test(next)) break;
      const leading = next.match(/^\s*/)?.[0] ?? "";
      if (leading.replace(/\t/g, "    ").length >= 2) {
        parts.push(next.trim());
        j += 1;
        continue;
      }
      break;
    }
    const parsed = parseTaskText(joinSoftLines(parts));
    const firstLineText = parseTaskText(task[2]).text;
    const plainText = normalizeActionItemText(stripInlineEmphasis(parsed.text));
    const plainFirstLineText = normalizeActionItemText(stripInlineEmphasis(firstLineText));
    tasks.push({
      text: parsed.text,
      done: task[1].toLowerCase() === "x",
      timestampMs: parsed.timestampMs,
      firstLineText,
      plainText,
      plainFirstLineText,
    });
    i = j;
  }
  return tasks;
}

function normalizeActionItemText(text: string): string {
  return text.trim().replace(/\s+/g, " ");
}

/**
 * Legacy notes may store `[mm:ss]` markers inside action item text while
 * `timestamp_ms` is still null. Normalize them with the same strict rules as
 * Markdown task extraction before matching or saving.
 */
export function normalizeActionItemForMatch(item: NoteActionItem): NoteActionItem {
  const owner = item.owner ?? null;
  const parsed = parseTaskText(item.text);
  if (item.timestamp_ms !== null && item.timestamp_ms !== undefined) {
    // Legacy backfilled items can keep `[mm:ss]` markers inside text even when
    // timestamp_ms is already set; strip them without replacing the timestamp.
    return {
      ...item,
      text: parsed.timestampMs !== null ? parsed.text : item.text,
      owner,
      timestamp_ms: item.timestamp_ms,
    };
  }
  if (parsed.timestampMs !== null) {
    return { ...item, text: parsed.text, owner, timestamp_ms: parsed.timestampMs };
  }
  return { ...item, owner, timestamp_ms: null };
}

function exactTaskKey(text: string, timestampMs: number | null): string {
  return `${normalizeActionItemText(text)}\u0000${timestampMs ?? "null"}`;
}

function itemFallbackKeys(item: NoteActionItem): string[] {
  const keys = new Set<string>();
  const normalized = normalizeActionItemText(item.text);
  if (!normalized) return [];
  keys.add(normalized);
  const plain = normalizeActionItemText(stripInlineEmphasis(normalized));
  if (plain) keys.add(plain);
  return [...keys];
}

function taskFallbackKeys(task: MarkdownTask): string[] {
  const keys = new Set<string>();
  for (const candidate of [task.plainText, task.firstLineText, task.plainFirstLineText, task.text]) {
    if (!candidate) continue;
    const normalized = normalizeActionItemText(candidate);
    if (!normalized) continue;
    keys.add(normalized);
    const plain = normalizeActionItemText(stripInlineEmphasis(normalized));
    if (plain) keys.add(plain);
  }
  return [...keys];
}

function isFallbackTaskMatch(item: NoteActionItem, task: MarkdownTask): boolean {
  if ((item.timestamp_ms ?? null) !== (task.timestampMs ?? null)) return false;
  const itemKeys = itemFallbackKeys(item);
  if (itemKeys.length === 0) return false;
  const taskKeys = new Set(taskFallbackKeys(task));
  return itemKeys.some((key) => taskKeys.has(key));
}

function pairUniqueFallback(
  itemIndices: ReadonlyArray<number>,
  taskIndices: ReadonlyArray<number>,
  matches: (itemIndex: number, taskIndex: number) => boolean,
): Array<[number, number]> {
  const itemCandidates = new Map<number, number[]>();
  const taskCandidates = new Map<number, number[]>();
  for (const itemIndex of itemIndices) {
    const candidates: number[] = [];
    for (const taskIndex of taskIndices) {
      if (!matches(itemIndex, taskIndex)) continue;
      candidates.push(taskIndex);
      const existing = taskCandidates.get(taskIndex) ?? [];
      existing.push(itemIndex);
      taskCandidates.set(taskIndex, existing);
    }
    itemCandidates.set(itemIndex, candidates);
  }
  const pairs: Array<[number, number]> = [];
  for (const itemIndex of itemIndices) {
    const candidates = itemCandidates.get(itemIndex) ?? [];
    if (candidates.length !== 1) continue;
    const taskIndex = candidates[0];
    if ((taskCandidates.get(taskIndex) ?? []).length !== 1) continue;
    pairs.push([itemIndex, taskIndex]);
  }
  return pairs;
}

/**
 * Display mapping for the overview list. Ambiguous duplicate groups stay
 * unmatched (null) so their checkboxes remain disabled in the UI.
 */
export function matchActionItemsToMarkdownTasks(
  actionItems: ReadonlyArray<NoteActionItem>,
  mdTasks: ReadonlyArray<MarkdownTask>,
): Array<number | null> {
  const normalizedItems = actionItems.map(normalizeActionItemForMatch);
  const result: Array<number | null> = normalizedItems.map(() => null);
  const pairedItems = new Set<number>();
  const pairedTasks = new Set<number>();

  const itemsByKey = new Map<string, number[]>();
  const tasksByKey = new Map<string, number[]>();
  normalizedItems.forEach((item, index) => {
    const key = exactTaskKey(item.text, item.timestamp_ms);
    itemsByKey.set(key, [...(itemsByKey.get(key) ?? []), index]);
  });
  mdTasks.forEach((task, index) => {
    const key = exactTaskKey(task.text, task.timestampMs);
    tasksByKey.set(key, [...(tasksByKey.get(key) ?? []), index]);
  });
  for (const [key, itemIndices] of itemsByKey) {
    const taskIndices = tasksByKey.get(key);
    if (itemIndices.length !== 1 || taskIndices?.length !== 1) continue;
    result[itemIndices[0]] = taskIndices[0];
    pairedItems.add(itemIndices[0]);
    pairedTasks.add(taskIndices[0]);
  }

  const remainingItems = new Map<string, number[]>();
  const remainingTasks = new Map<string, number[]>();
  normalizedItems.forEach((item, index) => {
    if (pairedItems.has(index)) return;
    const key = normalizeActionItemText(item.text);
    remainingItems.set(key, [...(remainingItems.get(key) ?? []), index]);
  });
  mdTasks.forEach((task, index) => {
    if (pairedTasks.has(index)) return;
    const key = normalizeActionItemText(task.text);
    remainingTasks.set(key, [...(remainingTasks.get(key) ?? []), index]);
  });
  for (const [key, itemIndices] of remainingItems) {
    const taskIndices = remainingTasks.get(key);
    if (itemIndices.length !== 1 || taskIndices?.length !== 1) continue;
    result[itemIndices[0]] = taskIndices[0];
  }

  const usedTasks = new Set(result.filter((value): value is number => value !== null));
  const unmatchedItems = normalizedItems
    .map((_, index) => index)
    .filter((index) => result[index] === null);
  const unmatchedTasks = mdTasks
    .map((_, index) => index)
    .filter((index) => !usedTasks.has(index));
  const fallbackPairs = pairUniqueFallback(
    unmatchedItems,
    unmatchedTasks,
    (itemIndex, taskIndex) => isFallbackTaskMatch(normalizedItems[itemIndex], mdTasks[taskIndex]),
  );
  for (const [itemIndex, taskIndex] of fallbackPairs) {
    result[itemIndex] = taskIndex;
  }
  return result;
}

/**
 * Sync mapping: duplicate `(normalizedText, timestampMs)` tasks consume existing
 * items one-to-one in occurrence order; unique text pairs still match as a
 * fallback.
 */
export function pairActionItemsToMarkdownTasks(
  actionItems: ReadonlyArray<NoteActionItem>,
  mdTasks: ReadonlyArray<MarkdownTask>,
): Array<number | null> {
  const normalizedItems = actionItems.map(normalizeActionItemForMatch);
  const result: Array<number | null> = normalizedItems.map(() => null);
  const pairedTasks = new Set<number>();
  const tasksByKey = new Map<string, number[]>();
  mdTasks.forEach((task, index) => {
    const key = exactTaskKey(task.text, task.timestampMs);
    tasksByKey.set(key, [...(tasksByKey.get(key) ?? []), index]);
  });
  const nextByKey = new Map<string, number>();
  normalizedItems.forEach((item, index) => {
    const key = exactTaskKey(item.text, item.timestamp_ms);
    const taskIndices = tasksByKey.get(key);
    if (!taskIndices) return;
    const position = nextByKey.get(key) ?? 0;
    const taskIndex = taskIndices[position];
    if (taskIndex === undefined) return;
    result[index] = taskIndex;
    pairedTasks.add(taskIndex);
    nextByKey.set(key, position + 1);
  });

  const remainingItems = new Map<string, number[]>();
  const remainingTasks = new Map<string, number[]>();
  normalizedItems.forEach((item, index) => {
    if (result[index] !== null) return;
    const key = normalizeActionItemText(item.text);
    remainingItems.set(key, [...(remainingItems.get(key) ?? []), index]);
  });
  mdTasks.forEach((task, index) => {
    if (pairedTasks.has(index)) return;
    const key = normalizeActionItemText(task.text);
    remainingTasks.set(key, [...(remainingTasks.get(key) ?? []), index]);
  });
  for (const [key, itemIndices] of remainingItems) {
    const taskIndices = remainingTasks.get(key);
    if (itemIndices.length !== 1 || taskIndices?.length !== 1) continue;
    result[itemIndices[0]] = taskIndices[0];
  }

  const usedTasks = new Set(result.filter((value): value is number => value !== null));
  const unmatchedItems = normalizedItems
    .map((_, index) => index)
    .filter((index) => result[index] === null);
  const unmatchedTasks = mdTasks
    .map((_, index) => index)
    .filter((index) => !usedTasks.has(index));
  const fallbackPairs = pairUniqueFallback(
    unmatchedItems,
    unmatchedTasks,
    (itemIndex, taskIndex) => isFallbackTaskMatch(normalizedItems[itemIndex], mdTasks[taskIndex]),
  );
  for (const [itemIndex, taskIndex] of fallbackPairs) {
    result[itemIndex] = taskIndex;
  }
  return result;
}

interface TaggedActionItem {
  item: NoteActionItem;
  kind: "bound" | "overview";
  prevTaskIndex: number | null;
}

function pairUniqueByText(
  itemIndices: ReadonlyArray<number>,
  taskIndices: ReadonlyArray<number>,
  itemText: (index: number) => string,
  taskText: (index: number) => string,
): Array<[number, number]> {
  const itemsByText = new Map<string, number[]>();
  for (const index of itemIndices) {
    const key = itemText(index);
    itemsByText.set(key, [...(itemsByText.get(key) ?? []), index]);
  }
  const tasksByText = new Map<string, number[]>();
  for (const index of taskIndices) {
    const key = taskText(index);
    tasksByText.set(key, [...(tasksByText.get(key) ?? []), index]);
  }
  const pairs: Array<[number, number]> = [];
  for (const [key, oldIndices] of itemsByText) {
    const newIndices = tasksByText.get(key);
    if (oldIndices.length !== 1 || newIndices?.length !== 1) continue;
    pairs.push([oldIndices[0], newIndices[0]]);
  }
  return pairs;
}

export function reconcileActionItemsForSourceSave(
  previousMarkdown: string,
  nextMarkdown: string,
  previous: ReadonlyArray<NoteActionItem> = [],
): NoteActionItem[] {
  const normalizedPrevious = previous.map(normalizeActionItemForMatch);
  const previousTasks = extractMarkdownTasks(previousMarkdown);
  const previousMapping = pairActionItemsToMarkdownTasks(normalizedPrevious, previousTasks);
  const boundEntries: TaggedActionItem[] = [];
  const overviewEntries: TaggedActionItem[] = [];
  normalizedPrevious.forEach((item, index) => {
    const prevTaskIndex = previousMapping[index];
    if (prevTaskIndex === null) {
      overviewEntries.push({ item, kind: "overview", prevTaskIndex: null });
    } else {
      boundEntries.push({ item, kind: "bound", prevTaskIndex });
    }
  });
  // Bound items take priority over overview-only items on the same exact key.
  const entries = [...boundEntries, ...overviewEntries];
  const nextTasks = extractMarkdownTasks(nextMarkdown);
  const matchedByTask = new Map<number, TaggedActionItem>();
  const pairings: Array<number | null> = entries.map(() => null);

  // Step 1: exact (normalizedText, timestampMs) occurrence pairing across all old items.
  const taskQueuesByKey = new Map<string, number[]>();
  nextTasks.forEach((task, index) => {
    const key = exactTaskKey(task.text, task.timestampMs);
    taskQueuesByKey.set(key, [...(taskQueuesByKey.get(key) ?? []), index]);
  });
  const taskPosByKey = new Map<string, number>();
  entries.forEach((entry, entryIndex) => {
    const key = exactTaskKey(entry.item.text, entry.item.timestamp_ms);
    const queue = taskQueuesByKey.get(key);
    if (!queue) return;
    const position = taskPosByKey.get(key) ?? 0;
    const taskIndex = queue[position];
    if (taskIndex === undefined) return;
    taskPosByKey.set(key, position + 1);
    pairings[entryIndex] = taskIndex;
    matchedByTask.set(taskIndex, entry);
  });

  // Step 2: remaining bound items may follow unique text matches even if timestamps changed.
  const remainingBound = entries
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry, index }) => entry.kind === "bound" && pairings[index] === null)
    .map(({ index }) => index);
  const remainingTasksAfterExact = nextTasks
    .map((_, index) => index)
    .filter((index) => !matchedByTask.has(index));
  const boundPairs = pairUniqueByText(
    remainingBound,
    remainingTasksAfterExact,
    (index) => normalizeActionItemText(entries[index].item.text),
    (index) => normalizeActionItemText(nextTasks[index].text),
  );
  for (const [entryIndex, taskIndex] of boundPairs) {
    pairings[entryIndex] = taskIndex;
    matchedByTask.set(taskIndex, entries[entryIndex]);
  }

  const fallbackBound = entries
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry, index }) => entry.kind === "bound" && pairings[index] === null)
    .map(({ index }) => index);
  const fallbackBoundTasks = nextTasks
    .map((_, index) => index)
    .filter((index) => !matchedByTask.has(index));
  const boundFallbackPairs = pairUniqueFallback(
    fallbackBound,
    fallbackBoundTasks,
    (entryIndex, taskIndex) =>
      isFallbackTaskMatch(entries[entryIndex].item, nextTasks[taskIndex]),
  );
  for (const [entryIndex, taskIndex] of boundFallbackPairs) {
    pairings[entryIndex] = taskIndex;
    matchedByTask.set(taskIndex, entries[entryIndex]);
  }

  // Step 3: overview-only items merge only with unique text when timestamps are compatible.
  const remainingOverview = entries
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry, index }) => entry.kind === "overview" && pairings[index] === null)
    .map(({ index }) => index);
  const remainingTasks = nextTasks
    .map((_, index) => index)
    .filter((index) => !matchedByTask.has(index));
  const overviewPairs = pairUniqueByText(
    remainingOverview,
    remainingTasks,
    (index) => normalizeActionItemText(entries[index].item.text),
    (index) => normalizeActionItemText(nextTasks[index].text),
  );
  for (const [entryIndex, taskIndex] of overviewPairs) {
    const old = entries[entryIndex].item;
    const task = nextTasks[taskIndex];
    const oldTs = old.timestamp_ms ?? null;
    if (oldTs !== null && task.timestampMs !== null && oldTs !== task.timestampMs) continue;
    pairings[entryIndex] = taskIndex;
    matchedByTask.set(taskIndex, entries[entryIndex]);
  }

  const fallbackOverview = entries
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry, index }) => entry.kind === "overview" && pairings[index] === null)
    .map(({ index }) => index);
  const fallbackOverviewTasks = nextTasks
    .map((_, index) => index)
    .filter((index) => !matchedByTask.has(index));
  const overviewFallbackPairs = pairUniqueFallback(
    fallbackOverview,
    fallbackOverviewTasks,
    (entryIndex, taskIndex) =>
      isFallbackTaskMatch(entries[entryIndex].item, nextTasks[taskIndex]),
  );
  for (const [entryIndex, taskIndex] of overviewFallbackPairs) {
    pairings[entryIndex] = taskIndex;
    matchedByTask.set(taskIndex, entries[entryIndex]);
  }

  const result = nextTasks.map((task, taskIndex) => {
    const matched = matchedByTask.get(taskIndex);
    if (!matched) {
      return {
        text: task.plainText || task.text,
        owner: null,
        done: task.done,
        timestamp_ms: task.timestampMs,
      };
    }
    const old = matched.item;
    let done = task.done;
    if (matched.kind === "bound" && matched.prevTaskIndex !== null) {
      const prevTask = previousTasks[matched.prevTaskIndex];
      // Only an explicit source checkbox change may override the structured state.
      if (prevTask && prevTask.done === task.done) done = old.done;
    }
    return {
      text: task.plainText || task.text,
      owner: old.owner ?? null,
      done,
      timestamp_ms: task.timestampMs ?? old.timestamp_ms ?? null,
    };
  });
  entries.forEach((entry, entryIndex) => {
    if (entry.kind !== "overview" || pairings[entryIndex] !== null) return;
    result.push({ ...entry.item, owner: entry.item.owner ?? null });
  });
  return result;
}

export function syncActionItemsFromMarkdown(
  markdown: string,
  previous: ReadonlyArray<NoteActionItem> = [],
): NoteActionItem[] {
  return reconcileActionItemsForSourceSave(markdown, markdown, previous);
}

export const syncStructuredTasks = reconcileActionItemsForSourceSave;
