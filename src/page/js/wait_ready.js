(function waitReady(ms, quiet, watch) {
    return new Promise(resolve => {
        let done = false, armed = false, timer, observer, roots = 0;
        const seen = new WeakSet();
        const earliest = performance.now() + watch;
        let changed = false;
        const deadline = setTimeout(() => finish('timeout'), ms);
        function finish(result) {
            if (done) return;
            done = true;
            clearTimeout(timer);
            clearTimeout(deadline);
            document.removeEventListener('DOMContentLoaded', ready);
            document.removeEventListener('readystatechange', complete);
            if (observer) observer.disconnect();
            resolve(result);
        }
        function arm() {
            if (done) return;
            clearTimeout(timer);
            // Overlap the navigation watch with quiet only once we have
            // observed an effect. Keep the full grace for deferred handlers.
            const effect = changed || (watch && window[Symbol.for('m')]?.n > 0);
            const floor = earliest - performance.now() + (effect ? 0 : quiet);
            timer = setTimeout(() => finish('settled'), Math.max(quiet, Math.ceil(floor)));
        }
        function observe(root) {
            if (!root || seen.has(root) || done) return;
            if (++roots > 2000) return finish('partial');
            seen.add(root);
            observer.observe(root, {childList:true, subtree:true, characterData:true});
            scan(root);
        }
        function visit(el) {
            if (el.shadowRoot) observe(el.shadowRoot);
            if (el.tagName === 'IFRAME') observe(el.contentDocument);
        }
        function scan(root) {
            if (root.nodeType === 1) visit(root);
            const nodes = root.querySelectorAll('*');
            for (let i = 0; !done && i < nodes.length; i++) visit(nodes[i]);
        }
        function ready(event) {
            if (done || armed || (event && !event.isTrusted)) return;
            armed = true;
            if (!quiet) return finish('ready');
            // Attribute-only animation must not keep the page busy forever.
            observer = new MutationObserver(list => {
                changed = true;
                for (const r of list) {
                    for (const n of r.addedNodes) if (n.nodeType === 1) scan(n);
                }
                arm();
            });
            observe(document);
            arm();
        }
        function complete() {
            if (document.readyState === 'complete') ready();
        }
        // Chrome enters interactive BEFORE deferred/module scripts run.
        // The navigation timing entry covers a DOMContentLoaded we missed.
        if (document.readyState === 'complete' ||
            (document.readyState === 'interactive' &&
             performance.getEntriesByType('navigation')[0]?.domContentLoadedEventEnd > 0)) {
            ready();
        } else {
            document.addEventListener('DOMContentLoaded', ready);
            document.addEventListener('readystatechange', complete);
        }
    });
})
