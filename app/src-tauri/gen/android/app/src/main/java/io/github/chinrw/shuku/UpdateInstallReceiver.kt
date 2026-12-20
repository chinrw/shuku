package io.github.chinrw.shuku

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build

class UpdateInstallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val sessionId = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
        if (sessionId < 0) return

        val status = intent.getIntExtra(
            PackageInstaller.EXTRA_STATUS,
            PackageInstaller.STATUS_FAILURE,
        )
        val statusMessage = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
        val statusCode = when {
            status == PackageInstaller.STATUS_PENDING_USER_ACTION ->
                PackageInstallStatusCode.PENDING_USER_ACTION
            status == PackageInstaller.STATUS_SUCCESS ->
                PackageInstallStatusCode.SUCCESS
            status == PackageInstaller.STATUS_FAILURE ->
                PackageInstallStatusCode.FAILURE
            status == PackageInstaller.STATUS_FAILURE_BLOCKED ->
                PackageInstallStatusCode.FAILURE_BLOCKED
            status == PackageInstaller.STATUS_FAILURE_ABORTED ->
                PackageInstallStatusCode.FAILURE_ABORTED
            status == PackageInstaller.STATUS_FAILURE_INVALID ->
                PackageInstallStatusCode.FAILURE_INVALID
            status == PackageInstaller.STATUS_FAILURE_CONFLICT ->
                PackageInstallStatusCode.FAILURE_CONFLICT
            status == PackageInstaller.STATUS_FAILURE_STORAGE ->
                PackageInstallStatusCode.FAILURE_STORAGE
            status == PackageInstaller.STATUS_FAILURE_INCOMPATIBLE ->
                PackageInstallStatusCode.FAILURE_INCOMPATIBLE
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
                status == PackageInstaller.STATUS_FAILURE_TIMEOUT ->
                PackageInstallStatusCode.FAILURE_TIMEOUT
            else -> PackageInstallStatusCode.UNKNOWN
        }

        val outcome = mapInstallOutcome(statusCode, statusMessage)
        val confirmIntent = if (outcome is InstallOutcome.PendingUserAction) {
            extractConfirmIntent(intent)
        } else {
            null
        }
        UpdateInstallerPlugin.handleInstallCallback(context, sessionId, outcome, confirmIntent)
    }

    @Suppress("DEPRECATION")
    private fun extractConfirmIntent(intent: Intent): Intent? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
        } else {
            intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
        }
}
