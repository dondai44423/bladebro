// A top-level return requires a function body. Probe Script grammar in a
// disposable scope. The leading throw stops before the first user statement.
(function (source) {
  try {
    eval("throw null;\n" + source);
  } catch (error) {
    if (error === null) return true;
    if (error instanceof SyntaxError || error instanceof EvalError) return false;
    throw error;
  }
  throw new Error("eval did not run the statement probe");
})
