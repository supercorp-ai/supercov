package com.supercov.core;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import org.junit.jupiter.api.Test;

class PlatformTest {
    @Test
    void platformsAreNamedAsTheReleasesNameThem() {
        assertEquals("linux-x64-gnu", Platform.name("Linux", "amd64", false));
        assertEquals("linux-arm64-musl", Platform.name("Linux", "aarch64", true));
        assertEquals("darwin-arm64", Platform.name("Mac OS X", "aarch64", false));
        assertEquals("darwin-x64", Platform.name("Mac OS X", "x86_64", false));
        assertEquals("win32-x64", Platform.name("Windows Server 2025", "amd64", false));
        assertEquals("win32-arm64", Platform.name("Windows 11", "aarch64", false));
        assertThrows(SupercovException.class, () -> Platform.name("Linux", "riscv64", false));
        assertThrows(SupercovException.class, () -> Platform.name("SunOS", "x86_64", false));
    }

    /** The release this build was made for has an archive for this machine. */
    @Test
    void thisMachineHasARelease() throws Exception {
        assertEquals(64, Binary.release().getProperty(Platform.current()).length());
    }
}
