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

function parseTimestampMs(raw: string): number | null {
  const parts = raw.split(":").map((p) => Number.parseInt(p, 10));
  if (parts.some((n) => Number.isNaN(n) || n < 0)) return null;
  if (parts.length === 2) {
    const [m, s] = parts;
    return (m * 60 + s) * 1000;
  }
  if (parts.length === 3) {
    const [h, m, s] = parts;
    return (h * 3600 + m * 60 + s) * 1000;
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
    const ms = parseTimestampMs(ts);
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

function isTableSeparator(line: string): boolean {
  const t = line.trim();
  if (!t.includes("|")) return false;
  const cells = t
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|");
  return cells.length >= 2 && cells.every((c) => /^\s*:?-{3,}:?\s*$/.test(c));
}

function splitTableRow(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((c) => c.trim());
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
        `<figure class="md-figure"><img class="md-img" src="${resolvedSrc}" alt="${altSafe}" data-zoom-src="${resolvedSrc}" data-zoom-alt="${altSafe}" loading="lazy" />${captionHtml}</figure>`,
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
          `<div class="md-mermaid-card" data-mermaid-id="${mId}"><div class="md-mermaid-head"><span class="md-mermaid-title">结构化矢量图</span><div class="md-mermaid-tools"><button type="button" class="md-mermaid-btn" data-mermaid-export="${mId}">保存 SVG</button><button type="button" class="md-mermaid-btn" data-mermaid-copy="${encoded}">复制源码</button></div></div><div class="md-mermaid-canvas" data-mermaid-code="${encoded}"><pre class="md-pre"><code>${escapeHtml(joined)}</code></pre></div></div>`,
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
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].trim().includes("|") && lines[i].trim().length > 0) {
        rows.push(splitTableRow(lines[i]));
        i += 1;
      }
      const th = headers.map((h) => `<th>${formatInline(h)}</th>`).join("");
      const tb = rows
        .map(
          (r) =>
            `<tr>${headers.map((_h, idx) => `<td>${formatInline(r[idx] ?? "")}</td>`).join("")}</tr>`,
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
      while (i < lines.length && lines[i].trim().startsWith(">")) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ""));
        i += 1;
      }
      const body = quoteLines.map((q) => formatInline(q)).join("<br />");
      html.push(`<blockquote class="md-quote">${body}</blockquote>`);
      continue;
    }

    // Unordered or task list
    if (/^[-*+]\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^[-*+]\s+/.test(lines[i].trim())) {
        const itemRaw = lines[i].trim().replace(/^[-*+]\s+/, "");
        const taskMatch = itemRaw.match(/^\[([ xX])\]\s+(.+)$/);
        if (taskMatch) {
          const checked = taskMatch[1].toLowerCase() === "x";
          const currentIdx = taskIndex++;
          items.push(
            `<li class="md-task-item${checked ? " is-done" : ""}"><label class="md-task-label"><input type="checkbox" class="md-task-check" data-task-index="${currentIdx}" ${checked ? "checked" : ""} /><span>${formatInline(taskMatch[2])}</span></label></li>`,
          );
        } else {
          items.push(`<li>${formatInline(itemRaw)}</li>`);
        }
        i += 1;
      }
      html.push(`<ul class="md-list">${items.join("")}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\d+\.\s+/.test(trimmed)) {
      const items: string[] = [];
      while (i < lines.length && /^\d+\.\s+/.test(lines[i].trim())) {
        const itemRaw = lines[i].trim().replace(/^\d+\.\s+/, "");
        items.push(`<li>${formatInline(itemRaw)}</li>`);
        i += 1;
      }
      html.push(`<ol class="md-list md-olist">${items.join("")}</ol>`);
      continue;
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
 * Toggle the N-th GFM task checkbox (`- [ ]` / `- [x]`) in a Markdown document.
 */
export function toggleMarkdownTask(markdown: string, targetIndex: number): string {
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
      const nextMark = match[2].toLowerCase() === "x" ? " " : "x";
      lines[i] = `${match[1]}${nextMark}${match[3]}`;
      break;
    }
    idx += 1;
  }
  return lines.join("\n");
}
