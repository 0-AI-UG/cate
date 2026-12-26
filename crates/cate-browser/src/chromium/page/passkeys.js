// Passkeys cannot work here: macOS gives them only to apps that Apple entitled,
// and Chromium's own prompts have no window to show in. A page is told so at
// once instead of waiting for an answer that never comes. This runs in the
// page's own world, before the page does.
(() => {
    if (!globalThis.PublicKeyCredential || !globalThis.CredentialsContainer) return;
    const refused = () => Promise.reject(
        new DOMException("Passkeys are not available in this browser.", "NotAllowedError"));
    for (const name of ["create", "get"]) {
        const others = CredentialsContainer.prototype[name];
        CredentialsContainer.prototype[name] = function (options) {
            return options?.publicKey ? refused() : others.apply(this, arguments);
        };
    }
    const no = () => Promise.resolve(false);
    PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable = no;
    PublicKeyCredential.isConditionalMediationAvailable = no;
})();
