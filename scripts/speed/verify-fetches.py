from pathlib import Path
for directory in ['runtime/javascript', 'crates/supercov-engine/runtime-assets/javascript']:
    path = Path(directory) / 'atomic.mjs'
    code = path.read_text()
    assert code.count('return Promise.resolve({ id: file });') == 1
    assert code.count('    const rpc = state.rpc;') == 1
    code = code.replace('    const rpc = state.rpc;', '''    let used = 0, checked = 0;
    const rpc = state.rpc;''')
    code = code.replace('return Promise.resolve({ id: file });', '''used++;
        return rpc.fetch(id, mode).then(answer => {
            if (answer.id !== file || answer.externalize || Object.keys(answer).length !== 1)
                throw new Error("Shared file failed verification: " + id);
            checked++;
            return answer;
        });''')
    code = code.replace('            if (name === "onCollected")', '''            if (name === "onCollected") {
                appendFileSync(process.env.SUPERCOV_VITE_STATS, JSON.stringify({ used, checked, collecting: false }) + "\\n");
            }
            if (name === "onCollected")''')
    path.write_text(code)
