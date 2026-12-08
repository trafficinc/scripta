# Objects and classes

Scripta classes provide declared fields, constructors, and instance methods.
Instances have reference identity and use the existing `->` member syntax.
String concatenation remains `.` and module access remains `::`. For collection
syntax, see [array expressions](arrays.md).

## Classes and methods

```scripta
class User {
    $name: string;
    $tags = [];

    function __construct($name: string) {
        $this->name = $name;
    }

    function greet(): string {
        return "Hello, " . $this->name;
    }
}

$user = new User("Ada");
echo $user->greet();
$user->tags[] = "developer";
$alias = $user;
$alias->name = "Grace";
echo $user->greet();
```

Class declarations belong at file top level. The entry script hoists interfaces before direct
class declarations and functions; required files retain declaration-order
execution. Fields and methods are public by default, with no export declaration.
Member names must be distinct, including between fields and methods. Built-in
type names and built-in exception names cannot be class names. General class
inheritance, private methods, protected/explicit public modifiers, static
members, traits, magic hooks, and operator overloading are not included.

Declare fields explicitly with optional type annotations and default expressions.
Defaults evaluate independently for every instance in the class declaration's
lexical environment. They cannot access an instance `$this`. Untyped mutable
fields without defaults start as null; typed fields and readonly fields without
defaults remain uninitialized
until assigned. Reading one raises `PropertyError`; accessing or assigning unknown
fields does too. Field annotations use the same strict types as function
parameters. A failed type/budget check preserves the old field value.

`new User(arguments)` calls `__construct` when present. Without a constructor,
only zero arguments are accepted. Constructors must return null (including
implicit return or `void`); other returns fail. Initialization failures do not
publish an instance into the assignment destination, but prior external effects
are not rolled back. Methods use existing default/variadic parameters and return
annotations. `$this` is the receiver and cannot be reassigned or used as a
parameter/loop/catch binding. Method-created closures can capture it. Reading a
method as `$user->greet` returns a callable bound to that instance.

Instances have reference identity: `$other = $user` shares the same instance,
and `===` compares instance identity. Lists and maps still copy their own storage;
objects inside copies remain shared. Native object behavior is unchanged. JSON
does not automatically serialize instances: explicitly project fields into maps
or lists. No built-in list methods are added; existing helpers and `$items[]`
remain available.

## Named construction and data initialization

Constructor calls accept parameter names without `$`:

```scripta
$users = new UserService(notifier: new EmailNotifier());
```

Names match the concrete `__construct` declaration exactly. Positional arguments
may precede named arguments; positional arguments after a named argument, repeated
names, unknown names, and supplying a parameter both positionally and by name are
errors. Expressions evaluate once in source order, then bind to parameters by
name. Omitted optional parameters evaluate their ordinary defaults in parameter
order, with earlier parameter bindings available. Explicit null remains a supplied
value. Renaming a constructor parameter therefore changes its named-call API.

Named construction cannot be combined with argument spread and cannot supply a
variadic parameter or positional variadic tail. A variadic constructor may still
receive named fixed parameters, with an empty variadic tail. Positional calls and
spread remain available. Exception construction retains positional arguments.
Names and required parameters are validated before argument expressions execute;
argument types are checked during parameter binding. Constructor argument lists
accept a trailing comma. Ordinary function and method calls remain positional.

For plain data, a class without a constructor can use a braced initializer:

```scripta
class User {
    readonly $name: string;
    $tags: list = [];
}

$user = new User { name: "Ada", tags: ["developer"] };
```

`new Alias::User { ... }` also works. Every field without a declaration default
must be supplied, including untyped fields. Omitted fields with defaults evaluate
those defaults independently for each instance; supplied fields skip their defaults.
Empty initializers and trailing commas are accepted. Field names use member-name
spellings, without `$`, and must be unique. Unknown fields, missing required fields,
and unauthorized private fields raise `PropertyError` before initializer values
execute. Supplied expressions evaluate once in source order, followed by omitted
defaults in declaration order. Field types and normal object budgets are enforced.

Braced initialization is limited to non-exception classes without `__construct`;
it cannot bypass constructor validation. Private fields require the existing
lexical access of the declaring class; omitted private fields with defaults need
no external access. Readonly fields are initialized directly once, and subsequent
writes remain forbidden. No constructor initialization privilege is granted to
initializer expressions or defaults. Instances retain reference identity.

Failed construction preserves the assignment destination; earlier expression
side effects are not rolled back. `scripta check` diagnoses known local argument
names, missing required parameters/fields, and primitive type mismatches. Private
access, imported declarations, and nominal type compatibility remain runtime checks.
See [the runnable construction example](../examples/construction.scripta).

## Private fields

Prefix a field declaration with `private` to restrict reads and writes to methods
of its declaring class and functions created lexically within those methods:

```scripta
class Account {
    private $balance: int = 0;
    function deposit($amount: int): int {
        $this->balance += $amount;
        return $this->balance;
    }
}
```

The restriction applies to literal and dynamic member access, compound assignment,
list/map updates, and callable-valued fields. It is checked before returning a
field value or committing a write; denied access raises `PropertyError`. A plain
assignment retains ordinary RHS evaluation order and does not roll back RHS side
effects. Unauthorized reads report private access even for uninitialized fields.

Methods can access private fields on other instances of the same declaring class.
Escaping closures and nested functions created inside methods retain that lexical
access, including through host callback invocation and garbage collection. Outside
functions and callbacks acquire no access merely because a method invokes them.
Field default expressions do not inherit the constructing caller's access.
Required files and functions they declare also receive no caller access, even
when an unaliased include shares the caller's variable bindings.
Classes with identical names in different modules have different access identities.
Exception subclasses cannot access a base class's private fields directly, while
inherited methods keep their declaring class's access.

Fields without a modifier and all methods remain public. `private` currently
applies only to fields. Interfaces still declare public method contracts. Private
methods, protected fields and explicit `public` modifiers are
unsupported. Type checks, logical byte limits, initialization and failed-assignment
rules are unchanged. Access decisions are runtime checks; passing `check` does not
certify field access. See [private-fields.scripta](../examples/private-fields.scripta)
for a runnable account example with an escaping reader and a rejected external write.

## Readonly fields

Declare a field `readonly` to assign its value once. Combine it with `private`
in either order to keep an injected dependency private:

```scripta
class Service {
    private readonly $store: Store;
    function __construct($store: Store) {
        $this->store = $store;
    }
}
```

A declaration default initializes the field for each instance, including an
explicit `null` default. Without a default, a readonly field is uninitialized,
even without a type annotation. For ordinary constructor calls, its first successful assignment must occur
directly in its declaring class's constructor invoked by `new`, on that call's
receiver. Braced data initialization can instead initialize the field directly. Reads before initialization raise `PropertyError`. Construction does
not require every field to be initialized; any field left unset remains unreadable.

Helpers, nested/escaping functions, callbacks, required files and field/parameter defaults
receive no constructor initialization rights. A constructor cannot initialize a
peer instance. Explicit later calls to `__construct` grant no initialization
rights, including on an object that escaped a failed construction. An inherited
exception constructor can initialize its own declaring class's fields; an
overriding constructor cannot initialize ancestor readonly fields.

Reassignment, compound assignment and indexed/list-append updates raise
`PropertyError` for both literal and dynamic names. Private access is checked
first; readonly restrictions precede assignment type and byte-limit checks. A
failed type or budget check leaves the destination uninitialized or unchanged.
Ordinary RHS effects still occur before a plain assignment is rejected.

Readonly applies to the field's value, not to the referenced object: its public
fields and methods can still mutate it. Lists/maps remain value collections;
updating an element through the readonly field is forbidden, while modifying a
separate collection copy is allowed. Objects inside those collections remain
shared and mutable. `readonly` applies only to fields and cannot be repeated.
Restrictions are enforced at runtime; `check` does not certify readonly writes.
See [readonly-fields.scripta](../examples/readonly-fields.scripta) for an example
of interface-based constructor injection.

## Dynamic member access

Use a variable's string value as the field or method name, or braces for a
computed expression:

```scripta
$method = "save";
$object->$method();
$field = "name";
echo $object->$field;
$object->$field = "Ada";
$object->{$prefix . "Name"}();
$save = $object->$method;
$save();
```

Names must be strings; other types raise `TypeError` without conversion. Lookup
uses the exact case-sensitive string with the existing member resolver; names
are never parsed as source. Unknown or uninitialized members retain their ordinary
errors. Assignments cannot create undeclared fields. Reading a method returns a
callable bound to the resolved instance, including if the original receiver or
name variable subsequently changes. Callable-valued fields can also be invoked.

The receiver is evaluated and checked once, then the name is evaluated once.
Calls resolve the selected member before evaluating arguments. Assignments retain
the selected receiver and name before evaluating their right-hand side, including
compound assignment and nested list/map updates. For example,
`$object->$field[] = "tag"` appends to the selected list field. To compute a name
from a list, use `$object->{$names[0]}`; `$object->$names[0]` instead indexes the
selected member value.

Argument, return, field-type, native-object ownership/closed-state, read-only
property and resource checks follow ordinary member access. Failed type or budget
checks preserve the assignment destination; prior external side effects are not
rolled back. Dynamic access enforces the same private/readonly restrictions as literal
access. Names that do not occur in a script declaration follow the existing
unknown-member behavior; native objects retain their own property policies.

`check` diagnoses known non-string names and can use a braced string literal's
known class/interface signature. It does not infer the contents of a string
variable; other dynamic member signatures remain runtime checks. No module is
loaded or expression executed by checking. Use an explicit allowlist before
dispatching names supplied by configuration or commands, as demonstrated in
[dynamic-members.scripta](../examples/dynamic-members.scripta). Dynamic `::` calls,
variable class names and reflection are separate, unsupported syntax.

## Interfaces and composition

An interface declares public method signatures, ending in semicolons instead of
bodies. A class explicitly declares `implements Interface` or
`implements First, Second`. Compose objects by storing a dependency in a typed
field and calling its methods:

```scripta
interface Notifier {
    function send($message: string): string;
}

class EmailNotifier implements Notifier {
    function send($text: string): string {
        return "Email: " . $text;
    }
}

class UserService {
    private readonly $notifier: Notifier;

    function __construct($notifier: Notifier) {
        $this->notifier = $notifier;
    }

    function register($name: string): string {
        return $this->notifier->send("Welcome, " . $name);
    }
}

$users = new UserService(new EmailNotifier());
echo $users->register("Ada");
```

Interfaces work in field, parameter, and return annotations. Matching methods
alone do not establish conformance: `implements` is required. Instances retain
their concrete class identity and methods; interfaces provide no implementation
and cannot be instantiated. Interface and class names share a declaration
namespace. Both reject built-in type names. Interface declarations belong at file
top level and may contain only unique method signatures, without fields,
constructors, static members, or inherited interfaces.

Implementation signatures must have the same parameter count, parameter and
return types, optional positions, and variadic positions. An omitted annotation
matches only an omitted annotation. Parameter names may differ. Types resolve in
each declaration's lexical environment, so aliases referring to the same class or
interface match; unrelated same-named module types do not. This first version has
no parameter or return type variance. Defaults in interface signatures mark
optional arguments and are never evaluated; calls use the implementing method's
default expressions, whose values need not match the interface's defaults.
Multiple interfaces may require the same method when their signatures agree.
Missing or incompatible methods and unresolved implemented interfaces raise
`ClassError`; duplicate implemented interfaces are declaration errors.
Signature errors identify the first differing parameter count, return annotation,
parameter annotation, optional position, or variadic position. Runtime errors
retain the implementing method's name span and defining source.

Entry-script interfaces and classes are hoisted, but implementation checks run
when execution reaches a class declaration, or before its first construction if
used earlier. This allows `require "contracts" as Contracts;` followed by
`class EmailNotifier implements Contracts::Notifier { ... }`. Required files keep
declaration-order execution: declare or require interfaces before implementing
classes. `scripta check` also checks entry-file interface contracts, including
known local ancestor methods and overrides. `E0311` identifies a missing method,
incompatible signature, duplicate implemented interface, or a local class used
as an interface. It reports the first mismatch per implemented contract.
Checking never executes defaults or constructors and never loads required files.
Module-qualified or unknown contracts, unresolved ancestry, and nominal type
identities that depend on imports remain runtime checks. Passing `check` does not
certify those unresolved contracts.

For a receiver known to have a local interface type, `check` uses that interface's
method signatures to check argument types and counts, including optional and
variadic parameters. It also tracks annotated return types and signatures of bound
method references. These call-site errors use `E0310`. For example, passing an
integer to `Notifier->send($message: string)` is diagnosed inside a function whose
parameter is typed `Notifier`, without needing a concrete implementation. Methods
outside the declared interface and imported or unknown receiver types remain
runtime checks; an interface does not restrict an object's additional methods.

See the [runnable composition example](../examples/interfaces.scripta) for
interchangeable notifiers, private readonly constructor dependencies, stackable
prefix decorators and a recording test double. The decorator implements
`Notifier` and delegates to another `Notifier`, so the service needs no knowledge
of either concrete class.
The service rejects empty names before delivery. The recording implementation
returns collection snapshots and can simulate a typed delivery failure. The
example asserts exact messages, decorator order, rejected external dependency
replacement, unchanged snapshots and error propagation. Email/SMS implementations
format results without sending anything; the example performs no external I/O.
Select a different implementation by constructing another service rather than
reassigning its dependency. Small interfaces, typed constructor dependencies,
and such test doubles are supported composition patterns; no dependency-injection
framework is required.

## Modules, types, and lifetime

```scripta
require "models" as Models;
$user = new Models::User("Ada");

function greet($user: Models::User): string {
    return $user->greet();
}
```

Module-scoped classes and interfaces are available directly through their require alias, without
exports. Methods retain the defining module's state, aliases, source locations,
and relative require resolution. Custom class annotations resolve lexical class
identity, not merely a matching name: two modules' `User` classes remain distinct.
Class-qualified field, parameter, and return annotations use class identity;
catch clauses retain the existing exception-name/type-name matching rules.
Functions and classes use separate declaration namespaces. A visible class
cannot be redeclared in the same scope. Nested direct class declarations are not
supported. Objects and bound methods belong to their creating runtime and cannot
be used to access another runtime's scope arena.

Instance fields live in tracing-managed scopes, so object self-cycles, cycles
through collections, and bound-method/closure cycles can be reclaimed. Host-held
objects and methods retain their referenced scopes while the runtime is alive.
Runtime drop releases arena-owned fields even if an opaque object handle remains
outside it. Instances share the runtime's scope and construction/call depth limits.

## Resource limits and failure behavior

Each instance's field budget includes declared field slots, field-name bytes,
and owned payload. References to other script instances occupy handles rather
than recursively expanding cyclic graphs. These are logical value and scope
limits, not a process heap cap. Failed expressions preserve assignment
destinations; script cleanup remains subject to the existing fatal-limit rules.

See [the runnable example](../examples/objects-arrays.scripta),
[native tests](testing.md), and [the language specification](language-spec.md).

## Exception classes

`class ValidationError extends Error {}` declares an exception class. A single
base may be a built-in exception, another script exception, or a module-qualified
exception such as `Errors::ValidationError`. `extends` precedes `implements`.
Ordinary classes and interfaces cannot be bases. Cycles are rejected, and an
exception hierarchy contains at most 64 classes, including `Error`.
Resolution occurs at declaration execution or first construction, like interface
validation. Required files retain declaration order.

Exception subclasses inherit fields, methods, constructors, and explicit
interface contracts. Field defaults and annotations, inherited methods, and
constructors resolve names in their declaring class's lexical environment.
Fields cannot redeclare inherited members. Methods may override inherited
methods, but must continue satisfying inherited interface contracts. There is no
`super` or parent-call syntax. Exception metadata properties cannot be redeclared
or assigned, including through compound or indexed assignment.

Every exception constructor takes a string message and optional Error/null
cause. The runtime initializes read-only metadata before invoking an inherited
or overridden script `__construct` with the supplied arguments. An overridden
constructor must therefore accept the arguments used at construction and return
null. Additional declared fields can be initialized there or through defaults.
Base-class annotations accept descendants; identity remains lexical across
module aliases. Causes preserve the original object, including custom fields
and methods. Cause chains allow at most 128 links and are traced with ordinary
script-object fields, so unreachable cycles through user fields can be reclaimed.

Metadata, retained trace strings, cause handles, custom fields, and materialized
trace collections obey logical value budgets. Creating or catching an error can
itself exceed a core budget; that failure remains fatal. Trace length shares the
runtime call-depth ceiling. Cancellation and fatal failures retain their existing
catch/finally boundaries. See [exception semantics](language-spec.md#exceptions-and-control-flow)
and the runnable [exceptions example](../examples/exceptions.scripta).
