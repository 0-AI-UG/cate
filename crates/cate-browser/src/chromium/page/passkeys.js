// Passkeys cannot work here. Pages are told there are none (the host switches
// WebAuthn off), and one that asks without looking is refused at once instead
// of waiting for an answer that never comes. This runs in the page's own world.
(() => {
    if (!globalThis.CredentialsContainer) return;
    const refused = () => Promise.reject(
        new DOMException("Passkeys are not available in this browser.", "NotAllowedError"));
    for (const name of ["create", "get"]) {
        const others = CredentialsContainer.prototype[name];
        CredentialsContainer.prototype[name] = function (options) {
            return options?.publicKey ? refused() : others.apply(this, arguments);
        };
    }
})();
