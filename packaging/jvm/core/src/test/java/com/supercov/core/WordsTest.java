package com.supercov.core;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.util.Arrays;
import java.util.Collections;
import org.junit.jupiter.api.Test;

class WordsTest {
    @Test
    void wordsAreSplitAtSpacesAndNotInsideQuotes() {
        assertEquals(Collections.emptyList(), Words.of("  "));
        assertEquals(Arrays.asList("test", "--tests", "a b", "-Px=1 2", ""), Words.of(" test\t--tests 'a b' -Px=\"1 2\" ''\n"));
        assertEquals(Arrays.asList("it's", "C:\\a"), Words.of("\"it's\" C:\\a"));
        assertThrows(SupercovException.class, () -> Words.of("test 'a"));
    }

    @Test
    void aQuotedWordIsOneWordToTheShell() {
        assertEquals("/a/supercov", Words.quoted("/a/supercov", false));
        assertEquals("'/a b/it'\\''s'", Words.quoted("/a b/it's", false));
        assertEquals("C:\\a\\supercov.exe", Words.quoted("C:\\a\\supercov.exe", true));
        assertEquals("\"C:\\a b\\supercov.exe\"", Words.quoted("C:\\a b\\supercov.exe", true));
    }
}
