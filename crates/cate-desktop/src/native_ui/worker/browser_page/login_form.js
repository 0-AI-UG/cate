// This code runs in the admitted top document. A cross-origin frame cannot
// supply or receive a login through this bridge.
const slot = Symbol.for("cate.browser.login-field");

function focusedLogin() {
    let doc = document;
    let field = doc.activeElement;
    let x = 0;
    let y = 0;
    for (let depth = 0; field?.matches("iframe, frame"); depth++) {
        if (depth === 8 || !field.contentDocument) return null;
        const bounds = field.getBoundingClientRect();
        x += bounds.left + field.clientLeft;
        y += bounds.top + field.clientTop;
        doc = field.contentDocument;
        if (doc.location.origin !== location.origin) return null;
        field = doc.activeElement;
    }

    const isField = input => input?.matches("input:not(:disabled):not([readonly])")
        && input.getClientRects().length > 0;
    const hasAutocomplete = (input, token) => input.autocomplete.split(/\s+/).includes(token);
    const isPassword = input => isField(input) && input.type === "password"
        && !hasAutocomplete(input, "new-password");
    const isUsername = input => isField(input) && ["text", "email", "tel"].includes(input.type)
        && !["off", "one-time-code"].includes(input.autocomplete);
    if (!isField(field)) return null;
    const inputs = field.form ? Array.from(field.form.elements) : [field];
    let username = null;
    let password = null;
    if (isPassword(field)) {
        password = field;
        const preceding = inputs.slice(0, inputs.indexOf(field)).filter(isUsername);
        username = preceding.find(input => hasAutocomplete(input, "username"))
            || preceding.find(input => input.type === "email")
            || preceding.at(-1) || null;
    } else if (isUsername(field) && (hasAutocomplete(field, "username")
        || (inputs.find(isPassword) && field.type === "email"))) {
        username = field;
        password = inputs.find(isPassword) || null;
    } else {
        return null;
    }
    return { doc, field, username, password, x, y };
}

function observeLogin(origin, token) {
    delete globalThis[slot];
    if (location.origin !== origin) return null;
    const login = focusedLogin();
    if (!login) return null;
    const bounds = login.field.getBoundingClientRect();
    const x = bounds.left + login.x;
    const bottom = bounds.bottom + login.y;
    if (x + bounds.width <= 0 || bottom <= 0 ||
        x >= innerWidth || bottom - bounds.height >= innerHeight) return null;
    globalThis[slot] = { ...login, origin, token };
    return { token, x, bottom, viewportWidth: innerWidth, viewportHeight: innerHeight,
        needsPassword: login.password !== null };
}

function currentLogin(origin, token) {
    const saved = globalThis[slot];
    if (origin !== location.origin || saved?.token !== token || saved.origin !== origin) return null;
    const current = focusedLogin();
    if (!current || saved.doc !== current.doc || saved.field !== current.field ||
        saved.username !== current.username || saved.password !== current.password) return null;
    return current;
}

function fillLogin(origin, token, username, password) {
    const login = currentLogin(origin, token);
    delete globalThis[slot];
    if (!login || (login.password !== null) !== (typeof password === "string")) return false;
    const view = login.doc.defaultView;
    const set = Object.getOwnPropertyDescriptor(view.HTMLInputElement.prototype, "value").set;
    if (login.username) set.call(login.username, username);
    if (login.password) set.call(login.password, password);
    for (const field of [login.username, login.password]) {
        if (field && field.isConnected) {
            field.dispatchEvent(new view.Event("input", { bubbles: true }));
            field.dispatchEvent(new view.Event("change", { bubbles: true }));
        }
    }
    return true;
}
