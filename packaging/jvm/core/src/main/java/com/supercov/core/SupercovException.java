package com.supercov.core;

/** Why a task could not answer, or that what it was asked to check does not hold. */
public final class SupercovException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    public SupercovException(String message) {
        super(message);
    }
}
