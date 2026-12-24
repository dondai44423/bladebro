// Read ValidityState directly. checkValidity() fires invalid events, and
// validationMessage can contain user input or arbitrary page text.
function invalidReason(control) {
    if (control.willValidate && control.validity && !control.validity.valid) {
        const v = control.validity;
        for (const reason of ['badInput', 'valueMissing', 'typeMismatch', 'patternMismatch',
                              'tooShort', 'tooLong', 'rangeUnderflow', 'rangeOverflow',
                              'stepMismatch', 'customError']) {
            if (v[reason]) return reason;
        }
        return 'invalid';
    }
    const aria = control.getAttribute('aria-invalid');
    return aria && aria.toLowerCase() !== 'false' ? 'aria-invalid' : undefined;
}
