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
    fun coordinatorMatchesActiveSessionCompletesOnceAndSupersedesCleanly() {
        val coordinator = UpdateInstallCoordinator<String, String>(initiallyForeground = true)
        assertNull(coordinator.peek(1))
        assertNull(coordinator.complete(1))

        assertNull(coordinator.register(42, "first"))
        assertEquals(UpdateInstallPhase.COMMITTED, coordinator.phaseOf(42))
        assertNull(coordinator.peek(99))
        assertEquals("first", coordinator.peek(42))
        // Peeking keeps the session active for the subsequent terminal broadcast.
        assertEquals("first", coordinator.peek(42))
        assertNull(coordinator.complete(99))
        assertEquals("first", coordinator.complete(42))
        // Duplicate terminal broadcasts are ignored.
        assertNull(coordinator.complete(42))
        assertNull(coordinator.peek(42))
        assertNull(coordinator.phaseOf(42))

        // Registering a new session returns any superseded entry for cleanup.
        assertNull(coordinator.register(7, "old"))
        assertEquals(7 to "old", coordinator.register(8, "new"))
        assertNull(coordinator.clearIfMatches(7))
        assertEquals("new", coordinator.clearIfMatches(8))
        assertNull(coordinator.peek(8))
    }

    @Test
    fun coordinatorDefersConfirmIntentInBackgroundAndLaunchesOnResume() {
        val coordinator = UpdateInstallCoordinator<String, String>(initiallyForeground = true)
        assertNull(coordinator.register(10, "invoke-10"))

        // User switches away during APK download -> onPause marks background.
        coordinator.onForegroundPaused()
        val deferred = coordinator.onPendingUserAction(10, "confirm-intent-10")
        assertEquals(PendingUserActionDecision.Deferred("invoke-10"), deferred)
        assertEquals(UpdateInstallPhase.DEFERRED_BACKGROUND, coordinator.phaseOf(10))

        // Stale session callback is ignored while session 10 is deferred.
        assertEquals(
            PendingUserActionDecision.Ignore,
            coordinator.onPendingUserAction(99, "confirm-intent-99"),
        )

        // Returning to foreground dispatches the deferred intent exactly once.
        val resumed = coordinator.onForegroundResumed()
        assertEquals(
            ForegroundResumeDecision.LaunchDeferred(10, "invoke-10", "confirm-intent-10"),
            resumed,
        )
        assertEquals(UpdateInstallPhase.CONFIRMING, coordinator.phaseOf(10))

        // System confirmation dialog opens (onPause) and later closes (onResume) without re-launching.
        coordinator.onForegroundPaused()
        val afterDialog = coordinator.onForegroundResumed()
        assertEquals(
            ForegroundResumeDecision.SchedulePostResumeCheck(10, "invoke-10"),
            afterDialog,
        )
        assertEquals(UpdateInstallPhase.CONFIRMING_RESUMED, coordinator.phaseOf(10))

        // Further resume events while settling do not re-trigger launch or duplicate checks.
        assertEquals(ForegroundResumeDecision.None, coordinator.onForegroundResumed())

        // Terminal broadcast settles the session cleanly.
        assertEquals("invoke-10", coordinator.complete(10))
        assertNull(coordinator.complete(10))
    }

    @Test
    fun coordinatorLaunchesImmediatelyInForegroundUnlessHostReportsNotForeground() {
        val coordinator = UpdateInstallCoordinator<String, String>(initiallyForeground = true)
        assertNull(coordinator.register(11, "invoke-11"))

        // Even if foreground flag is true, a live host check returning false defers safely.
        assertEquals(
            PendingUserActionDecision.Deferred("invoke-11"),
            coordinator.onPendingUserAction(11, "confirm-11", hostForeground = false),
        )
        assertEquals(UpdateInstallPhase.DEFERRED_BACKGROUND, coordinator.phaseOf(11))

        assertEquals("invoke-11", coordinator.complete(11))
        assertNull(coordinator.register(12, "invoke-12"))
        assertEquals(
            PendingUserActionDecision.LaunchNow("invoke-12", "confirm-12"),
            coordinator.onPendingUserAction(12, "confirm-12", hostForeground = true),
        )
        assertEquals(UpdateInstallPhase.CONFIRMING, coordinator.phaseOf(12))
    }

    @Test
    fun coordinatorCleansUpOnPhaseTimeoutOverallTimeoutAndHostDestruction() {
        val coordinator = UpdateInstallCoordinator<String, String>(initiallyForeground = false)

        // 1. Deferred background timeout cleans up the session and ignores stale phase mismatches.
        assertNull(coordinator.register(20, "invoke-20"))
        coordinator.onPendingUserAction(20, "confirm-20")
        assertNull(coordinator.onTimeout(20, UpdateInstallPhase.COMMITTED))
        assertNull(coordinator.onTimeout(99, UpdateInstallPhase.DEFERRED_BACKGROUND))
        assertEquals("invoke-20", coordinator.onTimeout(20, UpdateInstallPhase.DEFERRED_BACKGROUND))
        assertNull(coordinator.peek(20))

        // 2. Post-resume settle timeout releases wedged sessions when OEM drops FAILURE_ABORTED.
        coordinator.onForegroundResumed()
        assertNull(coordinator.register(21, "invoke-21"))
        coordinator.onPendingUserAction(21, "confirm-21")
        coordinator.onForegroundPaused()
        coordinator.onForegroundResumed()
        assertEquals(UpdateInstallPhase.CONFIRMING_RESUMED, coordinator.phaseOf(21))
        assertEquals("invoke-21", coordinator.onTimeout(21, UpdateInstallPhase.CONFIRMING_RESUMED))
        assertNull(coordinator.complete(21))

        // 3. Overall timeout (expectedPhase == null) bounds CONFIRMING too.
        assertNull(coordinator.register(22, "invoke-22"))
        coordinator.onPendingUserAction(22, "confirm-22")
        assertEquals("invoke-22", coordinator.onTimeout(22, expectedPhase = null))
        assertNull(coordinator.peek(22))

        // 4. Host destruction before confirmation abandons the OS session; during confirmation it
        // releases the invoke/UPDATE_LOCK without killing an active system confirmation dialog.
        assertNull(coordinator.register(23, "invoke-23"))
        assertEquals(
            HostDestroyCleanup(sessionId = 23, token = "invoke-23", abandonSession = true),
            coordinator.onHostDestroyed(),
        )
        assertNull(coordinator.peek(23))

        coordinator.onForegroundPaused()
        assertNull(coordinator.register(24, "invoke-24"))
        coordinator.onPendingUserAction(24, "confirm-24")
        assertEquals(
            HostDestroyCleanup(sessionId = 24, token = "invoke-24", abandonSession = true),
            coordinator.onHostDestroyed(),
        )

        coordinator.onForegroundResumed()
        assertNull(coordinator.register(25, "invoke-25"))
        coordinator.onPendingUserAction(25, "confirm-25")
        assertEquals(
            HostDestroyCleanup(sessionId = 25, token = "invoke-25", abandonSession = false),
            coordinator.onHostDestroyed(),
        )
        assertNull(coordinator.onHostDestroyed())
    }
}
