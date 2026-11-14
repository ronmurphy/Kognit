//! The names a language, framework or test runner calls for you: a test
//! runner's `setUp`, Django's `get_queryset`, Unity's `Update`, a web
//! component's `connectedCallback`. Nothing in the project calls them by
//! name, so without these lists `code_map` would call them unused.
//!
//! Each list says which documentation it was read from. Only names that
//! mean that thing are listed, and each list applies only where it can
//! (a Django list only in a file that imports Django, Unity's only in a
//! file that uses `UnityEngine`), so a project's own `update` or `get`
//! elsewhere is still checked.
//!
//! Godot's callbacks (`_ready`, `_process`), Python's special methods
//! (`__init__`), tests (`test_…`, `#[test]`, Go's `Test…`) and decorated
//! code are recognised in `codemap.rs` itself, by their shape.

/// Where a definition stands, as much as the lists need to know.
pub struct Spot<'a> {
    /// The file's path in the project, with `/` between folders.
    pub rel: &'a str,
    /// The file's whole text.
    pub text: &'a str,
    /// `def`, `class`, `function`, `func`... as the Outline lists it.
    pub keyword: &'a str,
    pub name: &'a str,
    /// Whether it is inside a class or other body (a method).
    pub in_class: bool,
}

/// Why `spot` is reached without being named, if one of the lists says
/// it is.
pub fn reason(spot: &Spot) -> Option<&'static str> {
    let ext = spot.rel.rsplit('.').next().unwrap_or("");
    match ext {
        "py" => python(spot),
        "go" => go(spot),
        "cs" => unity(spot),
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" => script(spot),
        _ => None,
    }
}

// ---- Python ----------------------------------------------------------

/// unittest's set-up and tear-down, and its other names it calls.
/// From https://docs.python.org/3/library/unittest.html (TestCase,
/// IsolatedAsyncioTestCase, "Class and Module Fixtures", the load_tests
/// protocol).
const UNITTEST: &[&str] = &[
    "setUp",
    "tearDown",
    "setUpClass",
    "tearDownClass",
    "setUpModule",
    "tearDownModule",
    "asyncSetUp",
    "asyncTearDown",
    "load_tests",
];

/// pytest's xunit-style set-up and tear-down.
/// From https://docs.pytest.org/en/stable/how-to/xunit_setup.html
const PYTEST_XUNIT: &[&str] = &[
    "setup_module",
    "teardown_module",
    "setup_class",
    "teardown_class",
    "setup_method",
    "teardown_method",
    "setup_function",
    "teardown_function",
];

/// The methods Django's generic class-based views have for a subclass to
/// override.
/// From https://docs.djangoproject.com/en/stable/ref/class-based-views/flattened-index/
const DJANGO_VIEWS: &[&str] = &[
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "options",
    "head",
    "dispatch",
    "setup",
    "http_method_not_allowed",
    "render_to_response",
    "get_context_data",
    "get_object",
    "get_queryset",
    "get_paginator",
    "paginate_queryset",
    "get_form",
    "get_form_class",
    "get_form_kwargs",
    "form_valid",
    "form_invalid",
    "get_success_url",
    "get_initial",
    "get_prefix",
    "get_redirect_url",
    "get_template_names",
    "get_context_object_name",
    "get_slug_field",
    "get_allow_empty",
    "get_ordering",
    "get_paginate_by",
    "get_paginate_orphans",
];

/// Django's other names it calls on your classes:
/// - a model's, from https://docs.djangoproject.com/en/stable/ref/models/instances/
/// - a form's and a field's, from https://docs.djangoproject.com/en/stable/ref/forms/validation/
///   (with `clean_<field>`, matched by `clean_` in `python`)
/// - a management command's, from https://docs.djangoproject.com/en/stable/howto/custom-management-commands/
/// - an app's, from https://docs.djangoproject.com/en/stable/ref/applications/
/// - a middleware's, from https://docs.djangoproject.com/en/stable/topics/http/middleware/
const DJANGO_HOOKS: &[&str] = &[
    // Models.
    "save",
    "clean",
    "clean_fields",
    "from_db",
    "refresh_from_db",
    "get_absolute_url",
    // Forms and fields.
    "to_python",
    "validate",
    // Management commands.
    "handle",
    "add_arguments",
    // Apps.
    "ready",
    // Middleware.
    "process_view",
    "process_exception",
    "process_template_response",
    "process_request",
    "process_response",
];

fn python(spot: &Spot) -> Option<&'static str> {
    let name = spot.name;
    let file = spot.rel.rsplit('/').next().unwrap_or(spot.rel);
    // pytest collects `test_*.py` and `*_test.py`; `conftest.py` holds
    // fixtures and hooks for them.
    let test_file = (file.starts_with("test_") || file.ends_with("_test.py"))
        || file == "conftest.py";
    if UNITTEST.contains(&name) || (test_file && PYTEST_XUNIT.contains(&name)) {
        return Some("a test's set-up or tear-down, called by the test runner");
    }
    // "pytest only searches for hook implementations whose names start
    // with `pytest_`" (https://docs.pytest.org/en/stable/how-to/writing_hook_functions.html).
    if name.starts_with("pytest_") {
        return Some("a pytest hook, called by pytest");
    }
    // "`test` prefixed test functions or methods inside `Test` prefixed
    // test classes" (https://docs.pytest.org/en/stable/explanation/goodpractices.html).
    if spot.keyword == "class" && test_file && name.starts_with("Test") {
        return Some("a test class, collected by the test runner");
    }
    if imports_django(spot.text) {
        // A model's or a form's `class Meta`, read by Django.
        if spot.keyword == "class" && spot.in_class && name == "Meta" {
            return Some("Django's options for the class around it");
        }
        let method = spot.in_class && spot.keyword != "class";
        if method
            && (DJANGO_VIEWS.contains(&name)
                || DJANGO_HOOKS.contains(&name)
                || name.strip_prefix("clean_").is_some_and(|f| !f.is_empty()))
        {
            return Some("a Django hook, called by Django");
        }
    }
    None
}

/// Whether a Python file imports Django (`from django… import`, `import
/// django`), so its classes are likely Django's views, models and forms.
fn imports_django(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("from django") || line.starts_with("import django")
    })
}

// ---- Go --------------------------------------------------------------

/// `go test` runs `BenchmarkXxx`, `FuzzXxx` and `Example…` functions in
/// a `_test.go` file by their names (`Test…` is recognised in
/// `codemap.rs`). From https://pkg.go.dev/testing
fn go(spot: &Spot) -> Option<&'static str> {
    if !spot.rel.ends_with("_test.go") {
        return None;
    }
    // "Xxx does not start with a lowercase letter": `Benchmarking` is
    // not a benchmark, `BenchmarkSort` and `Benchmark_sort` are.
    let named = |prefix: &str| {
        spot.name
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_lowercase()))
    };
    // `Example`, `ExampleF`, `ExampleT_M`, with an optional suffix that
    // starts with `_` and a lower-case letter.
    if named("Benchmark") || named("Fuzz") || named("Example") {
        return Some("a benchmark, fuzz test or example, run by go test");
    }
    None
}

// ---- Unity (C#) ------------------------------------------------------

/// The messages Unity sends a MonoBehaviour: it finds these methods by
/// name, with no `override`.
/// From https://docs.unity3d.com/ScriptReference/MonoBehaviour.html ("Messages").
const UNITY_MESSAGES: &[&str] = &[
    "Awake",
    "FixedUpdate",
    "LateUpdate",
    "OnAnimatorIK",
    "OnAnimatorMove",
    "OnApplicationFocus",
    "OnApplicationPause",
    "OnApplicationQuit",
    "OnAudioFilterRead",
    "OnBecameInvisible",
    "OnBecameVisible",
    "OnChildRectTransformDimensionsChange",
    "OnCollisionEnter",
    "OnCollisionEnter2D",
    "OnCollisionExit",
    "OnCollisionExit2D",
    "OnCollisionStay",
    "OnCollisionStay2D",
    "OnControllerColliderHit",
    "OnDestroy",
    "OnDisable",
    "OnDrawGizmos",
    "OnDrawGizmosSelected",
    "OnEnable",
    "OnGUI",
    "OnJointBreak",
    "OnJointBreak2D",
    "OnMouseDown",
    "OnMouseDrag",
    "OnMouseEnter",
    "OnMouseExit",
    "OnMouseOver",
    "OnMouseUp",
    "OnMouseUpAsButton",
    "OnParticleCollision",
    "OnParticleSystemStopped",
    "OnParticleTrigger",
    "OnParticleUpdateJobScheduled",
    "OnPostRender",
    "OnPreCull",
    "OnPreRender",
    "OnRenderImage",
    "OnRenderObject",
    "OnTransformChildrenChanged",
    "OnTransformParentChanged",
    "OnTriggerEnter",
    "OnTriggerEnter2D",
    "OnTriggerExit",
    "OnTriggerExit2D",
    "OnTriggerStay",
    "OnTriggerStay2D",
    "OnValidate",
    "OnWillRenderObject",
    "Reset",
    "Start",
    "Update",
];

fn unity(spot: &Spot) -> Option<&'static str> {
    let unity_file = spot
        .text
        .lines()
        .any(|l| l.trim_start().starts_with("using UnityEngine"));
    (unity_file && spot.in_class && UNITY_MESSAGES.contains(&spot.name))
        .then_some("a Unity message, called by the engine")
}

// ---- JavaScript and TypeScript ---------------------------------------

/// A custom element's lifecycle callbacks.
/// From https://html.spec.whatwg.org/multipage/custom-elements.html
/// (a custom element definition's lifecycle callbacks).
const WEB_COMPONENTS: &[&str] = &[
    "connectedCallback",
    "disconnectedCallback",
    "connectedMoveCallback",
    "adoptedCallback",
    "attributeChangedCallback",
    "formAssociatedCallback",
    "formDisabledCallback",
    "formResetCallback",
    "formStateRestoreCallback",
];

/// What React calls on a class component.
/// From https://react.dev/reference/react/Component
const REACT: &[&str] = &[
    "render",
    "componentDidMount",
    "componentDidUpdate",
    "componentWillUnmount",
    "componentDidCatch",
    "getSnapshotBeforeUpdate",
    "shouldComponentUpdate",
    "getDerivedStateFromProps",
    "getDerivedStateFromError",
    "UNSAFE_componentWillMount",
    "UNSAFE_componentWillReceiveProps",
    "UNSAFE_componentWillUpdate",
    "componentWillMount",
    "componentWillReceiveProps",
    "componentWillUpdate",
];

/// Vue's lifecycle hooks in the Options API.
/// From https://vuejs.org/api/options-lifecycle.html, with Vue 2's
/// `beforeDestroy` and `destroyed` (https://v2.vuejs.org/v2/api/#Options-Lifecycle-Hooks).
const VUE: &[&str] = &[
    "beforeCreate",
    "created",
    "beforeMount",
    "mounted",
    "beforeUpdate",
    "updated",
    "beforeUnmount",
    "unmounted",
    "errorCaptured",
    "renderTracked",
    "renderTriggered",
    "activated",
    "deactivated",
    "serverPrefetch",
    "beforeDestroy",
    "destroyed",
];

/// Angular's lifecycle hooks.
/// From https://angular.dev/guide/components/lifecycle
const ANGULAR: &[&str] = &[
    "ngOnChanges",
    "ngOnInit",
    "ngDoCheck",
    "ngAfterContentInit",
    "ngAfterContentChecked",
    "ngAfterViewInit",
    "ngAfterViewChecked",
    "ngOnDestroy",
];

/// What Lit calls on a LitElement in its update cycle, past the web
/// component callbacks and `render` (React's list has it). Lit's
/// `update` is left out: the name is too common to stand for Lit.
/// From https://lit.dev/docs/components/lifecycle/
const LIT: &[&str] = &[
    "shouldUpdate",
    "willUpdate",
    "firstUpdated",
    "getUpdateComplete",
];

/// What the language itself calls: `String(x)`, `JSON.stringify(x)`,
/// `x + 1`.
/// From https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/Object
/// (`toString`, `valueOf`) and .../Global_Objects/JSON/stringify (`toJSON`).
const LANGUAGE: &[&str] = &["toString", "toJSON", "valueOf"];

fn script(spot: &Spot) -> Option<&'static str> {
    if !spot.in_class {
        return None;
    }
    let name = &spot.name;
    [WEB_COMPONENTS, REACT, VUE, ANGULAR, LIT, LANGUAGE]
        .iter()
        .any(|list| list.contains(name))
        .then_some("a lifecycle method, called by the browser or the framework")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Why `name`, defined as `keyword` (inside a class or not) in the
    /// file `rel` holding `text`, is reached.
    fn why(rel: &str, text: &str, keyword: &str, name: &str, in_class: bool) -> Option<&'static str> {
        reason(&Spot {
            rel,
            text,
            keyword,
            name,
            in_class,
        })
    }

    #[test]
    fn test_runners_call_their_set_up_and_hooks() {
        let py = "import unittest\n";
        assert!(why("tests/test_io.py", py, "def", "setUp", true).is_some());
        assert!(why("app/checks.py", py, "def", "tearDownModule", false).is_some());
        // pytest's names only in the files pytest collects.
        assert!(why("tests/test_io.py", "", "def", "setup_method", true).is_some());
        assert!(why("tests/io_test.py", "", "def", "teardown_module", false).is_some());
        assert!(why("app/io.py", "", "def", "setup_method", true).is_none());
        assert!(why("conftest.py", "", "def", "pytest_configure", false).is_some());
        assert!(why("tests/test_io.py", "", "class", "TestReading", false).is_some());
        assert!(why("app/io.py", "", "class", "TestReading", false).is_none());
        // Go: benchmarks, fuzz tests and examples, in test files only.
        assert!(why("sort_test.go", "", "func", "BenchmarkSort", false).is_some());
        assert!(why("sort_test.go", "", "func", "FuzzParse", false).is_some());
        assert!(why("sort_test.go", "", "func", "ExampleSort_reverse", false).is_some());
        assert!(why("sort_test.go", "", "func", "Example", false).is_some());
        assert!(why("sort_test.go", "", "func", "Benchmarking", false).is_none());
        assert!(why("sort.go", "", "func", "BenchmarkSort", false).is_none());
    }

    #[test]
    fn django_hooks_count_only_in_files_that_import_django() {
        let django = "from django.views.generic import ListView\n";
        assert!(why("shop/views.py", django, "def", "get_queryset", true).is_some());
        assert!(why("shop/views.py", django, "def", "get", true).is_some());
        assert!(why("shop/forms.py", django, "def", "clean_email", true).is_some());
        assert!(why("shop/models.py", django, "class", "Meta", true).is_some());
        assert!(why("shop/apps.py", django, "def", "ready", true).is_some());
        // Not a method, not in a Django file, or a bare `clean_`.
        assert!(why("shop/views.py", django, "def", "get", false).is_none());
        assert!(why("shop/cache.py", "import json\n", "def", "get_queryset", true).is_none());
        assert!(why("shop/forms.py", django, "def", "clean_", true).is_none());
        assert!(why("shop/views.py", django, "def", "summarise", true).is_none());
    }

    #[test]
    fn unity_messages_count_in_unity_scripts() {
        let unity = "using UnityEngine;\npublic class Player : MonoBehaviour {}\n";
        assert!(why("Assets/Player.cs", unity, "void", "Update", true).is_some());
        assert!(why("Assets/Player.cs", unity, "void", "OnTriggerEnter2D", true).is_some());
        assert!(why("Assets/Player.cs", unity, "void", "Jump", true).is_none());
        // A C# program that is not a Unity script.
        assert!(why("src/Worker.cs", "using System;\n", "void", "Update", true).is_none());
    }

    #[test]
    fn script_lifecycle_methods_count_inside_classes() {
        for name in ["connectedCallback", "formResetCallback", "render", "mounted", "ngOnInit", "firstUpdated", "toJSON"] {
            assert!(why("src/view.ts", "", "function", name, true).is_some(), "{name}");
        }
        // A plain function of that name is the project's own.
        assert!(why("src/view.ts", "", "function", "render", false).is_none());
        assert!(why("src/view.ts", "", "function", "update", true).is_none());
    }
}
