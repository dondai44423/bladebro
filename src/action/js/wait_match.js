// Keep the predicate authoritative. Mutations only schedule a fresh check,
// and the timer still covers CSS changes and independently updating frames.
(function waitMatch(probe, gone, ms) {
    return new Promise((resolve, reject) => {
        let observed, timer, expired, scheduled, last, present;
        const end = performance.now() + ms;
        function close() {
            clearTimeout(timer);
            clearTimeout(expired);
            if (observed) observed.disconnect();
        }
        function parsed() {
            return document.readyState === 'complete' ||
                (document.readyState === 'interactive' &&
                 performance.getEntriesByType('navigation')[0]?.domContentLoadedEventEnd > 0);
        }
        function check() {
            scheduled = false;
            last = performance.now();
            try {
                present = probe();
            } catch (err) {
                close();
                reject(err);
                return;
            }
            if (gone && present === null) {
                close();
                resolve('partial');
            } else if (present === !gone && (!gone || parsed())) {
                close();
                resolve(true);
            } else if (last >= end) {
                close();
                resolve(present === null ? 'partial' : false);
            } else {
                if (!observed) {
                    observed = new MutationObserver(() => {
                        if (scheduled) return;
                        scheduled = true;
                        clearTimeout(timer);
                        // Coalesce heavy DOM churn to at most one check per frame.
                        timer = setTimeout(check, Math.max(0, 16 - (performance.now() - last)));
                    });
                    observed.observe(document, {subtree:true, childList:true, attributes:true, characterData:true});
                    expired = setTimeout(() => {
                        close();
                        resolve(present === null ? 'partial' : false);
                    }, end - performance.now());
                }
                timer = setTimeout(check, 60);
            }
        }
        check();
    });
})
