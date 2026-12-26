// Saved logins, in an isolated world of every frame: the page's own scripts
// see none of this and cannot call it. It reports the login field that has the
// keyboard and a login that is sent off, and fills what it is given.
(() => {
    if (globalThis.__cateLogins) return;
    const send = (message) => globalThis.__cateLogin(JSON.stringify(message));
    // Page fields this world handed out a number for.
    const fields = new Map();
    let last = 0;
    let previousUsername = "";
    let shown = false;
    let filling = false;

    const visible = (field) => field.isConnected && !field.disabled && field.getClientRects().length > 0;
    const tokens = (field) => field.autocomplete.toLowerCase().split(/\s+/);
    const isText = (field) => field instanceof HTMLInputElement
        && ["text", "email", "tel"].includes(field.type.toLowerCase());
    const isUsername = (field) => isText(field)
        && (/username|email/.test(field.autocomplete) || field.type === "email"
            || /user|login|email|account|identifier/i.test(field.name + " " + field.id));
    const inputsOf = (field) => field.form
        ? Array.from(field.form.elements)
        : Array.from(field.getRootNode().querySelectorAll("input"));
    const remember = (field) => {
        for (const [id, held] of fields) {
            const known = held.deref();
            if (known === field) return id;
            if (!known) fields.delete(id);
        }
        fields.set(++last, new WeakRef(field));
        return last;
    };

    const dismiss = () => {
        if (!shown) return;
        shown = false;
        send({ kind: "dismiss" });
    };
    const offer = (field) => {
        // Filling a field gives it the keyboard; that asks for nothing.
        if (filling) return;
        if (!(field instanceof HTMLInputElement) || field.disabled || field.readOnly
            || (field.type !== "password" && !isUsername(field))) return dismiss();
        const rect = field.getBoundingClientRect();
        shown = true;
        send({
            kind: "focus", field: remember(field), origin: self.origin,
            left: Math.round(rect.left), bottom: Math.round(rect.bottom),
        });
    };
    const capture = (scope) => {
        const inputs = (scope instanceof HTMLFormElement
            ? Array.from(scope.elements) : Array.from(scope.querySelectorAll("input")))
            .filter((field) => field instanceof HTMLInputElement && !field.disabled);
        const username = inputs.find((field) => isUsername(field) && field.value)
            ?? inputs.find((field) => field.type === "text" && field.value);
        if (username) previousUsername = username.value;
        const passwords = inputs.filter((field) => field.type === "password" && field.value);
        const password = passwords.find((field) => field.autocomplete === "new-password")
            ?? passwords.find((field) => field.autocomplete === "current-password") ?? passwords[0];
        if (!password) return;
        send({
            kind: "submit", origin: self.origin, username: username?.value ?? previousUsername,
            password: password.value,
            usernameElement: username ? username.name || username.id : "",
            passwordElement: password.name || password.id,
        });
    };

    const listen = (type, then) => document.addEventListener(type, (event) => {
        // Events a script of the page made up count for nothing.
        if (event.isTrusted) then(event);
    }, true);
    listen("focusin", (event) => offer(event.composedPath()[0]));
    listen("pointerdown", (event) => {
        // A click into the field that has the keyboard shows the offer again.
        const target = event.composedPath()[0];
        if (target instanceof HTMLInputElement && document.activeElement === target) offer(target);
    });
    listen("focusout", dismiss);
    listen("scroll", dismiss);
    listen("submit", (event) => {
        if (event.target instanceof HTMLFormElement) capture(event.target);
    });
    // Before the page's handlers clear the fields or replace the form.
    listen("click", (event) => {
        if (!(event.target instanceof Element)) return;
        const button = event.target.closest("button,input[type=submit],input[type=button],[role=button]");
        if (!button || button.hasAttribute("disabled")) return;
        const label = button.getAttribute("aria-label")?.trim() || button.textContent?.trim()
            || button.getAttribute("value") || "";
        const element = button instanceof HTMLButtonElement || button instanceof HTMLInputElement;
        if (!(element && button.type === "submit")
            && !/sign\s*in|log\s*in|sign\s*up|create\s+(?:(?:an?|your)\s+)?account|register|continue|next|anmelden|weiter|fortfahren/i.test(label)) return;
        capture((element ? button.form : button.closest("form")) ?? document.body);
    });
    listen("keydown", (event) => {
        if (event.key === "Escape") dismiss();
        if (event.key === "Enter" && event.target instanceof HTMLInputElement) {
            capture(event.target.form ?? document.body);
        }
    });

    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    const set = (field, value) => {
        if (field.disabled || field.readOnly) return false;
        filling = true;
        field.focus();
        filling = false;
        setValue.call(field, value);
        field.dispatchEvent(new Event("input", { bubbles: true }));
        field.dispatchEvent(new Event("change", { bubbles: true }));
        return true;
    };
    const passwordIn = (scope) => {
        if (scope instanceof HTMLInputElement) return scope.type === "password" ? scope : null;
        const found = Array.from(scope.querySelectorAll("input[type=password]")).filter(visible);
        return found.find((field) => !tokens(field).includes("new-password")) || found[0] || null;
    };
    const usernameIn = (scope) => {
        if (scope instanceof HTMLInputElement) return isText(scope) ? scope : null;
        const found = Array.from(scope.querySelectorAll("input")).filter((field) => isText(field) && visible(field));
        return found.find((field) => /username|email/.test(field.autocomplete.toLowerCase()))
            || found.find((field) => field.type.toLowerCase() === "email")
            || found.find((field) => /user|login|email|account|identifier/i.test(field.name + " " + field.id))
            || (found.length === 1 ? found[0] : null);
    };
    const usernameFor = (password) => Array.from((password.form || password.ownerDocument.body)
        .querySelectorAll('input[autocomplete="username"],input[autocomplete="email"],input[type="email"],input[type="text"]'))
        .filter(visible).at(-1) || null;
    const passwordFor = (username) => {
        const found = inputsOf(username).filter((field) => field instanceof HTMLInputElement
            && field.form === username.form && field.type === "password" && !field.readOnly
            && !tokens(field).includes("new-password") && visible(field));
        return found.length === 1 ? found[0] : null;
    };
    const fillUsername = (field, username) => {
        // A step that asks for the password alone shows the username already.
        if (username && field.value !== username) set(field, username);
    };

    const at = (point) => {
        if (!point) return document.body;
        const element = document.elementFromPoint(point[0], point[1]);
        return element ? element.closest("input,form") || element : null;
    };

    globalThis.__cateLogins = {
        // The sign-in field under `point`, or of the document.
        resolve(point) {
            const scope = at(point);
            if (!scope) return null;
            const field = passwordIn(scope) || usernameIn(scope);
            return field ? { field: remember(field), origin: self.origin } : null;
        },
        fill(id, origin, username, password) {
            const field = fields.get(id)?.deref();
            if (self.origin !== origin || !field || !field.isConnected
                || field.ownerDocument !== document) return { code: "browser-login-target-changed" };
            const own = passwordIn(field) || (field.type === "password" ? field : null);
            if (own) {
                const name = usernameFor(own);
                if (name) fillUsername(name, username);
                return set(own, password)
                    ? { password: true, fields: 1 } : { code: "browser-fill-postcondition-failed" };
            }
            if (!isText(field)) return { code: "browser-login-target-changed" };
            fillUsername(field, username);
            const paired = passwordFor(field);
            if (!paired) return { password: false, fields: 1 };
            return set(paired, password)
                ? { password: true, fields: 2 } : { code: "browser-fill-postcondition-failed" };
        },
        signup(point, origin, password) {
            if (self.origin !== origin) return { code: "browser-login-origin-mismatch" };
            const scope = at(point);
            if (!scope) return { code: "browser-signup-field-not-found" };
            const fromInput = scope instanceof HTMLInputElement;
            const form = fromInput ? scope.form : null;
            const empty = () => {
                const root = fromInput ? (form || scope.getRootNode()) : scope;
                const found = Array.from(root instanceof HTMLFormElement
                    ? root.elements : root.querySelectorAll("input[type=password]"))
                    .filter((field) => field instanceof HTMLInputElement && (!fromInput || field.form === form)
                        && field.type === "password" && !field.value && !field.readOnly
                        && !tokens(field).includes("current-password") && visible(field));
                return found.find((field) => tokens(field).includes("new-password")) || found[0];
            };
            let filled = 0;
            // A field that keeps no value would be found again: stop after a few.
            for (let field = empty(); field && filled < 3 && set(field, password); field = empty()) filled++;
            return filled ? { password: true, fields: filled } : { code: "browser-signup-field-not-found" };
        },
    };
    // The keyboard may be there already.
    if (document.activeElement instanceof HTMLInputElement) offer(document.activeElement);
})();
