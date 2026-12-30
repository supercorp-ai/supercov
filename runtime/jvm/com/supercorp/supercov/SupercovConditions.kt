@file:OptIn(kotlin.contracts.ExperimentalContracts::class)
// Kotlin before 1.7 honours @OptIn only under -opt-in flags a build may not
// pass; the use is suppressed by name there, and opted in everywhere else.
@file:Suppress(
    "EXPERIMENTAL_API_USAGE_ERROR",
    "EXPERIMENTAL_IS_NOT_ENABLED",
    "OPT_IN_IS_NOT_ENABLED",
    "EXPERIMENTAL_ANNOTATION_ON_WRONG_TARGET",
)
// In full: shared Multiplatform code has no import of `kotlin.jvm` by default.
@file:kotlin.jvm.JvmName("SupercovConditions")

package com.supercorp.supercov

import kotlin.contracts.InvocationKind
import kotlin.contracts.contract

/*
 * What stands around a Kotlin condition in the copy (`jvm_instrumenter.rs`,
 * `jvm_schemata.rs`), and around a function's expression (`jvm_strong.rs`).
 * Each gives its value back, and a condition's contract tells the compiler
 * what the condition as written tells it, so that `if (name == "main")
 * name.length` still compiles where `name` may be null.
 *
 * Kotlin before 2.0 takes from a contract that a value is of a type or not
 * null, but not what an equality with a constant says. There the condition
 * names what is not null: `whenTrue` when it holds, `whenFalse` when it does
 * not, and `""`, which never is null, where it says nothing.
 *
 * Public in so many words: a module in explicit API mode compiles them too.
 */

/** A branch's condition: which way it went. */
public fun supercovBranch(yes: Int, no: Int, value: Boolean): Boolean {
    contract {
        returns(true) implies (value)
        returns(false) implies (!value)
    }
    return Supercov.b(yes, no, value)
}

public fun supercovBranch(yes: Int, no: Int, whenTrue: Any?, whenFalse: Any?, value: Boolean): Boolean {
    contract {
        returns(true) implies (value && whenTrue != null)
        returns(false) implies (!value && whenFalse != null)
    }
    return Supercov.b(yes, no, value)
}

/** A decision of several conditions: which way it went, and its vector. */
public fun supercovDecision(yes: Int, no: Int, decision: Int, value: Boolean): Boolean {
    contract {
        returns(true) implies (value)
        returns(false) implies (!value)
    }
    return Supercov.bd(yes, no, decision, value)
}

/** One condition of a decision. */
public fun supercovCondition(decision: Int, index: Int, prefix: Long, value: Boolean): Boolean {
    contract {
        returns(true) implies (value)
        returns(false) implies (!value)
    }
    return Supercov.c(decision, index, prefix, value)
}

public fun supercovCondition(decision: Int, index: Int, prefix: Long, whenTrue: Any?, whenFalse: Any?, value: Boolean): Boolean {
    contract {
        returns(true) implies (value && whenTrue != null)
        returns(false) implies (!value && whenFalse != null)
    }
    return Supercov.c(decision, index, prefix, value)
}

/**
 * A condition negated while its mutant is on. It is broken then, as PIT's
 * negated jump breaks it: the branch runs with what it relies on not so, and
 * fails there.
 */
public fun supercovNegate(file: Int, index: Int, value: Boolean): Boolean {
    contract {
        returns(true) implies (value)
        returns(false) implies (!value)
    }
    return if (Supercov.on(file, index)) !value else value
}

public fun supercovNegate(file: Int, index: Int, whenTrue: Any?, whenFalse: Any?, value: Boolean): Boolean {
    contract {
        returns(true) implies (value && whenTrue != null)
        returns(false) implies (!value && whenFalse != null)
    }
    return if (Supercov.on(file, index)) !value else value
}

/**
 * A function's expression, noted as reached. Inlined, and its body runs once,
 * as the compiler is told: a value it assigns is assigned after it.
 */
public inline fun <R> supercovReached(slot: Int, body: () -> R): R {
    contract {
        callsInPlace(body, InvocationKind.EXACTLY_ONCE)
    }
    Supercov.wreach(slot)
    return body()
}
