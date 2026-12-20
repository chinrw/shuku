package io.github.chinrw.shuku

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.nio.file.Files

class UpdateInstallerTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun resolveUpdateApkFileAcceptsDirectApkAndRejectsEscapesAndNonApks() {
        val cacheDir = tempFolder.newFolder("cache")
        val updatesDir = File(cacheDir, UPDATE_CACHE_SUBDIR).apply { mkdirs() }
        val validApk = File(updatesDir, "shuku-2004.apk").apply { writeBytes(byteArrayOf(0x50, 0x4B, 0x03, 0x04)) }

        assertEquals(validApk.canonicalFile, resolveUpdateApkFile(cacheDir, validApk.path))

        // Blank, missing, empty, non-apk, directory, nested dir, sibling prefix, traversal, escaping symlink
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, "") }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, "   ") }
        assertThrows(IllegalArgumentException::class.java) {
            resolveUpdateApkFile(cacheDir, File(updatesDir, "missing.apk").path)
        }

        val emptyApk = File(updatesDir, "empty.apk").apply { createNewFile() }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, emptyApk.path) }

        val partFile = File(updatesDir, "shuku-2004.apk.part").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, partFile.path) }

        val nestedDir = File(updatesDir, "nested").apply { mkdirs() }
        val nestedApk = File(nestedDir, "shuku-2004.apk").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, nestedDir.path) }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, nestedApk.path) }

        val siblingDir = File(cacheDir, "updates_evil").apply { mkdirs() }
        val siblingApk = File(siblingDir, "shuku-2004.apk").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, siblingApk.path) }

        val outsideApk = File(cacheDir, "outside.apk").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        val traversalPath = File(updatesDir, "../outside.apk").path
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, traversalPath) }

        val symlinkApk = File(updatesDir, "escape.apk")
        Files.createSymbolicLink(symlinkApk.toPath(), outsideApk.toPath())
        assertThrows(IllegalArgumentException::class.java) { resolveUpdateApkFile(cacheDir, symlinkApk.path) }
    }

    @Test
    fun validateArchiveMetadataEnforcesPackageVersionAndUpgradeMonotonicity() {
        validateArchiveMetadata(
            expectedPackageName = "io.github.chinrw.shuku",
            archivePackageName = "io.github.chinrw.shuku",
            archiveVersionCode = 2004L,
            expectedVersionCode = 2004L,
            installedVersionCode = 2003L,
        )

        // Missing archive info
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", null, 2004L, 2004L, 2003L)
        }
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "io.github.chinrw.shuku", null, 2004L, 2003L)
        }
        // Wrong package ID
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "com.example.other", 2004L, 2004L, 2003L)
        }
        // Invalid expected build
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "io.github.chinrw.shuku", 0L, 0L, 0L)
        }
        // Archive versionCode disagrees with manifest
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "io.github.chinrw.shuku", 2005L, 2004L, 2003L)
        }
        // Same version or downgrade rejected
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "io.github.chinrw.shuku", 2003L, 2003L, 2003L)
        }
        assertThrows(IllegalArgumentException::class.java) {
            validateArchiveMetadata("io.github.chinrw.shuku", "io.github.chinrw.shuku", 2002L, 2002L, 2003L)
        }
    }

    @Test
    fun mapInstallOutcomeProducesExpectedOutcomesAndReadableMessages() {
        assertEquals(
            InstallOutcome.PendingUserAction,
            mapInstallOutcome(PackageInstallStatusCode.PENDING_USER_ACTION, null),
        )
        assertEquals(
            InstallOutcome.Installed,
            mapInstallOutcome(PackageInstallStatusCode.SUCCESS, null),
        )
        assertEquals(
            InstallOutcome.Aborted,
            mapInstallOutcome(PackageInstallStatusCode.FAILURE_ABORTED, "User cancelled"),
        )

        val conflict = mapInstallOutcome(PackageInstallStatusCode.FAILURE_CONFLICT, null) as InstallOutcome.Failed
        assertTrue(conflict.message.contains("签名"))

        val storage = mapInstallOutcome(PackageInstallStatusCode.FAILURE_STORAGE, null) as InstallOutcome.Failed
        assertTrue(storage.message.contains("存储空间"))

        val invalid = mapInstallOutcome(PackageInstallStatusCode.FAILURE_INVALID, null) as InstallOutcome.Failed
        assertTrue(invalid.message.contains("无效"))

        val incompatible = mapInstallOutcome(PackageInstallStatusCode.FAILURE_INCOMPATIBLE, null) as InstallOutcome.Failed
        assertTrue(incompatible.message.contains("不兼容"))

        val blocked = mapInstallOutcome(PackageInstallStatusCode.FAILURE_BLOCKED, null) as InstallOutcome.Failed
        assertTrue(blocked.message.contains("阻止"))

        val timeout = mapInstallOutcome(PackageInstallStatusCode.FAILURE_TIMEOUT, null) as InstallOutcome.Failed
        assertTrue(timeout.message.contains("超时"))

        val genericWithDetail = mapInstallOutcome(PackageInstallStatusCode.FAILURE, "  INSTALL_FAILED_INTERNAL  ") as InstallOutcome.Failed
        assertEquals("安装失败：INSTALL_FAILED_INTERNAL", genericWithDetail.message)

        val unknownBlank = mapInstallOutcome(PackageInstallStatusCode.UNKNOWN, "   ") as InstallOutcome.Failed
        assertTrue(unknownBlank.message.contains("系统安装器返回失败"))
    }

    @Test
    fun pendingInstallRegistryMatchesActiveSessionAndCompletesOnce() {
        val registry = PendingInstallRegistry<String>()
        assertNull(registry.peek(1))
        assertNull(registry.complete(1))

        assertNull(registry.register(42, "first"))
        assertNull(registry.peek(99))
        assertEquals("first", registry.peek(42))
        // Peeking keeps the session active for the subsequent terminal broadcast.
        assertEquals("first", registry.peek(42))
        assertNull(registry.complete(99))
        assertEquals("first", registry.complete(42))
        // Duplicate terminal broadcasts are ignored.
        assertNull(registry.complete(42))
        assertNull(registry.peek(42))

        // Registering a new session returns any superseded entry for cleanup.
        assertNull(registry.register(7, "old"))
        assertEquals(7 to "old", registry.register(8, "new"))
        assertNull(registry.clearIfMatches(7))
        assertEquals("new", registry.clearIfMatches(8))
        assertNull(registry.peek(8))
    }
}
