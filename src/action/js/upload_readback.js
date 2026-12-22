// Check every file in input order. Probe only one byte per file and bound
// concurrent reads even when an agent supplies a large set of paths.
async function uploadReadback(expected) {
    const files = this.files;
    if (!files || files.length !== expected) return {count: files?.length || 0};
    const snapshot = Array.from(files);
    const items = [];
    for (let i = 0; i < snapshot.length; i += 8) {
        const chunk = await Promise.all(snapshot.slice(i, i + 8).map(async f => {
            let read = 'ok';
            try {
                await (f.size ? f.slice(0, 1) : f).arrayBuffer();
            } catch (e) {
                read = e?.name || 'error';
            }
            return {name: f.name, size: f.size, read};
        }));
        items.push(...chunk);
    }
    return {count: items.length, items};
}
