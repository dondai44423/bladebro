(function encodeCapture(observation) {
    const json = JSON.stringify(observation);
    // JSON.stringify escapes lone UTF-16 code units, which cannot be
    // decoded into Rust strings. Only revisit strings if such an escape
    // might be present. A literal "\ud800" in page text must stay literal.
    if (!json.includes('\\ud')) return json;
    return JSON.stringify(observation, (_, v) =>
        typeof v === 'string' ? v.replace(/[\uD800-\uDFFF]/gu, '\uFFFD') : v);
})
