const ghostty = Application("Ghostty");
if (!ghostty.running()) {
    throw new Error("Ghostty is not running");
}

function text(value, fallback) {
    if (value === undefined || value === null) return fallback;
    return String(value);
}

function listProps(specifier) {
    try {
        const value = specifier.properties();
        if (Array.isArray(value)) return value;
        if (value && typeof value.length === "number") {
            const rows = [];
            for (let i = 0; i < value.length; i++) rows.push(value[i]);
            return rows.length ? rows : null;
        }
        return null;
    } catch (_) {
        return null;
    }
}

function idOf(value) {
    if (value === undefined || value === null) return "";
    if (typeof value === "string" || typeof value === "number") return String(value);
    try {
        if (typeof value.id === "function") return text(value.id(), "");
        if (value.id !== undefined && value.id !== null) return text(value.id, "");
    } catch (_) {}
    return "";
}

function propAliases(name) {
    if (name === "workingDirectory") return ["workingDirectory", "working directory"];
    if (name === "focusedTerminal") return ["focusedTerminal", "focused terminal"];
    if (name === "name") return ["name", "title"];
    return [name];
}

function prop(record, name, read) {
    if (record) {
        const aliases = propAliases(name);
        for (let i = 0; i < aliases.length; i++) {
            const value = record[aliases[i]];
            if (value !== undefined && value !== null) return value;
        }
    }
    try {
        return read();
    } catch (_) {
        return undefined;
    }
}

const frontWindowId = (() => {
    try {
        return text(ghostty.frontWindow().id(), "");
    } catch (_) {
        return "";
    }
})();

const result = [];
const windows = ghostty.windows();
const windowProps = listProps(ghostty.windows);
for (let wi = 0; wi < windows.length; wi++) {
    const window = windows[wi];
    const wp = windowProps && windowProps[wi] ? windowProps[wi] : null;
    const winId = text(prop(wp, "id", () => window.id()), "");
    const winTitle = text(prop(wp, "name", () => window.name()), "");
    const tabs = window.tabs();
    const tabProps = listProps(window.tabs);
    for (let ti = 0; ti < tabs.length; ti++) {
        const tab = tabs[ti];
        const tp = tabProps && tabProps[ti] ? tabProps[ti] : null;
        const tabId = text(prop(tp, "id", () => tab.id()), "");
        const tabTitle = text(prop(tp, "name", () => tab.name()), "");
        const tabSelected = Boolean(prop(tp, "selected", () => tab.selected()));
        const tabIndex = Number(prop(tp, "index", () => tab.index())) || 0;
        const focusedRaw = prop(tp, "focusedTerminal", () => tab.focusedTerminal());
        const focusedId = idOf(focusedRaw);
        const terms = tab.terminals();
        const termProps = listProps(tab.terminals);
        for (let si = 0; si < terms.length; si++) {
            const terminal = terms[si];
            const p = termProps && termProps[si] ? termProps[si] : null;
            const termId = text(prop(p, "id", () => terminal.id()), "");
            result.push({
                terminal_key: termId,
                window_id: winId,
                tab_id: tabId,
                tab_index: tabIndex,
                cwd: text(prop(p, "workingDirectory", () => terminal.workingDirectory()), ""),
                tty: text(prop(p, "tty", () => terminal.tty()), ""),
                pid: Number(prop(p, "pid", () => terminal.pid())) || 0,
                window_title: winTitle,
                tab_title: tabTitle,
                tab_selected: tabSelected,
                terminal_title: text(prop(p, "name", () => terminal.name()), ""),
                focused: winId === frontWindowId && tabSelected && termId !== "" && termId === focusedId
            });
        }
    }
}
JSON.stringify(result);
