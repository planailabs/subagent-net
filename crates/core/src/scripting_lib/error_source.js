// The scripts' node:internal/errors/error_source (the prelude's own JavaScript, not node's), made when first required.
  // The first expression at a stack's top frame, as node's (tokens enough
  // for a call's `assert.ok(x)`): the line from the script's own source.
  function tokens(code) {
    const out = [];
    let i = 0;
    while (i < code.length) {
      const c = code[i];
      if (/\s/.test(c)) { i++; continue; }
      const start = i;
      if (/[A-Za-z_$]/.test(c)) { while (i < code.length && /[\w$]/.test(code[i])) { i++; } out.push({ start, label: "name" }); continue; }
      if (/[0-9]/.test(c)) { while (i < code.length && /[\w.]/.test(code[i])) { i++; } out.push({ start, label: "num" }); continue; }
      if (c === "'" || c === '"' || c === "`") { i++; while (i < code.length && code[i] !== c) { if (code[i] === "\\") { i++; } i++; } i++; out.push({ start, label: c === "`" ? "template" : "string" }); continue; }
      if (code.startsWith("?.", i)) { i += 2; out.push({ start, label: "?." }); continue; }
      i++;
      out.push({ start, label: c });
    }
    return out;
  }
  function getFirstExpression(code, startColumn) {
    const memberAccessTokens = [".", "?.", "[", "]"];
    const memberNameTokens = ["name", "string", "num"];
    let lastToken, firstMemberAccessNameToken, terminatingCol, parenLvl = 0;
    for (const token of tokens(code)) {
      if (token.start < startColumn) {
        if (token.label === ";") { firstMemberAccessNameToken = null; continue; }
        if (memberAccessTokens.includes(token.label) && lastToken?.label === "name") { firstMemberAccessNameToken ??= lastToken; }
        else if (!memberAccessTokens.includes(token.label) && !memberNameTokens.includes(token.label)) { firstMemberAccessNameToken = null; }
        lastToken = token;
        continue;
      }
      if (token.label === "(") { parenLvl++; continue; }
      if (token.label === ")") { parenLvl--; if (parenLvl === 0) { terminatingCol = token.start + 1; break; } continue; }
      if (token.label === ";") { terminatingCol = token; break; }
    }
    const start = firstMemberAccessNameToken?.start ?? startColumn;
    return code.slice(start, terminatingCol);
  }
  function getErrorSourceExpression(error) {
    const m = /\n    at (?:.*\()?script:(\d+):(\d+)\)?/.exec(error.stack);
    if (!m) { return; }
    const line = __sourceLine(Number(m[1]));
    if (typeof line !== "string") { return; }
    return getFirstExpression(line, Number(m[2]) - 1);
  }
  module.exports = { getErrorSourceExpression };
