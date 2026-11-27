/**
 * Produces a concise unified-style line diff for approval previews.
 */
export function createUnifiedDiff(
  oldText: string,
  newText: string,
  filePath: string,
  maxLines = 120,
): string {
  const oldLines = oldText.length === 0 ? [] : oldText.replace(/\r\n/g, '\n').split('\n');
  const newLines = newText.length === 0 ? [] : newText.replace(/\r\n/g, '\n').split('\n');

  if (oldLines.length === 0 && newLines.length === 0) {
    return `--- ${filePath}\n+++ ${filePath}\n(empty file)`;
  }

  // For very large files, fall back to a trim prefix/suffix diff to stay fast
  const ops =
    oldLines.length * newLines.length <= 250_000
      ? computeLcsDiff(oldLines, newLines)
      : computeBoundedDiff(oldLines, newLines);

  const out: string[] = [`--- a/${filePath}`, `+++ b/${filePath}`];
  const contextRadius = 2;

  const changeIndices: number[] = [];
  for (let i = 0; i < ops.length; i++) {
    if (ops[i].type !== 'eq') changeIndices.push(i);
  }

  if (changeIndices.length === 0) {
    return `--- ${filePath}\n+++ ${filePath}\n(no changes)`;
  }

  const keep = new Array<boolean>(ops.length).fill(false);
  for (const idx of changeIndices) {
    const start = Math.max(0, idx - contextRadius);
    const end = Math.min(ops.length - 1, idx + contextRadius);
    for (let j = start; j <= end; j++) {
      keep[j] = true;
    }
  }

  let inHunk = false;
  for (let i = 0; i < ops.length; i++) {
    if (!keep[i]) {
      if (inHunk) {
        out.push('...');
        inHunk = false;
      }
      continue;
    }
    inHunk = true;
    const op = ops[i];
    if (op.type === 'eq') out.push(` ${op.line}`);
    else if (op.type === 'del') out.push(`-${op.line}`);
    else out.push(`+${op.line}`);

    if (out.length >= maxLines) {
      out.push(`... (diff truncated at ${maxLines} lines)`);
      break;
    }
  }

  return out.join('\n');
}

interface DiffOp {
  type: 'eq' | 'del' | 'add';
  line: string;
}

function computeLcsDiff(a: string[], b: string[]): DiffOp[] {
  const n = a.length;
  const m = b.length;
  const dp: Int32Array[] = Array.from({ length: n + 1 }, () => new Int32Array(m + 1));

  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      if (a[i] === b[j]) {
        dp[i][j] = dp[i + 1][j + 1] + 1;
      } else {
        dp[i][j] = dp[i + 1][j] >= dp[i][j + 1] ? dp[i + 1][j] : dp[i][j + 1];
      }
    }
  }

  const ops: DiffOp[] = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      ops.push({ type: 'eq', line: a[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      ops.push({ type: 'del', line: a[i] });
      i++;
    } else {
      ops.push({ type: 'add', line: b[j] });
      j++;
    }
  }
  while (i < n) ops.push({ type: 'del', line: a[i++] });
  while (j < m) ops.push({ type: 'add', line: b[j++] });
  return ops;
}

function computeBoundedDiff(a: string[], b: string[]): DiffOp[] {
  let prefix = 0;
  while (prefix < a.length && prefix < b.length && a[prefix] === b[prefix]) {
    prefix++;
  }
  let suffix = 0;
  while (
    suffix < a.length - prefix &&
    suffix < b.length - prefix &&
    a[a.length - 1 - suffix] === b[b.length - 1 - suffix]
  ) {
    suffix++;
  }

  const ops: DiffOp[] = [];
  for (let i = Math.max(0, prefix - 2); i < prefix; i++) {
    ops.push({ type: 'eq', line: a[i] });
  }
  for (let i = prefix; i < a.length - suffix; i++) {
    ops.push({ type: 'del', line: a[i] });
  }
  for (let j = prefix; j < b.length - suffix; j++) {
    ops.push({ type: 'add', line: b[j] });
  }
  for (let i = a.length - suffix; i < Math.min(a.length, a.length - suffix + 2); i++) {
    ops.push({ type: 'eq', line: a[i] });
  }
  return ops;
}
