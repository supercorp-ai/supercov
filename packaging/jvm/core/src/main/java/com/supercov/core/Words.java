package com.supercov.core;

import java.util.ArrayList;
import java.util.List;

/** A command line's words, as a shell splits them: at spaces, but not inside quotes. */
public final class Words {
    private Words() {}

    public static List<String> of(String line) {
        List<String> words = new ArrayList<>();
        StringBuilder word = null;
        char quote = 0;
        for (char character : line.toCharArray()) {
            if (quote == 0 && Character.isWhitespace(character)) {
                if (word != null) {
                    words.add(word.toString());
                }
                word = null;
                continue;
            }
            if (word == null) {
                word = new StringBuilder();
            }
            if (quote == 0 && (character == '\'' || character == '"')) {
                quote = character;
            } else if (character == quote) {
                quote = 0;
            } else {
                word.append(character);
            }
        }
        if (quote != 0) {
            throw new SupercovException("A quote is not closed in: " + line);
        }
        if (word != null) {
            words.add(word.toString());
        }
        return words;
    }

    /** {@code word} as this machine's shell takes it back. */
    static String quoted(String word, boolean windows) {
        if (word.matches("[A-Za-z0-9_@%+=:,./\\\\-]+") && (windows || word.indexOf('\\') < 0)) {
            return word;
        }
        return windows ? '"' + word + '"' : "'" + word.replace("'", "'\\''") + "'";
    }
}
