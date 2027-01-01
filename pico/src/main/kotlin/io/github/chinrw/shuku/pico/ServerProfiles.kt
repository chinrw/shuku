package io.github.chinrw.shuku.pico

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.security.KeyStore
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import org.json.JSONArray
import org.json.JSONObject

data class ServerProfile(val address: String, val name: String, internal val ciphertext: String? = null) {
    val remembersToken get() = ciphertext != null
}

private fun origin(raw: String): String? {
    val text = normalizeAddress(raw.trim())
    val url = (if ("://" in text) text else "http://$text").toHttpUrlOrNull() ?: return null
    if (url.username.isNotEmpty() || url.password.isNotEmpty() || url.encodedPath != "/" ||
        url.query != null || url.fragment != null) return null
    return url.toString()
}

private fun loadProfiles(stored: String?, legacy: String?): List<ServerProfile> {
    if (stored == null) return listOfNotNull(legacy?.let(::origin)?.let { ServerProfile(it, it) })
    val items = runCatching { JSONArray(stored) }.getOrNull() ?: return emptyList()
    return (0 until items.length()).mapNotNull { index ->
        val item = items.optJSONObject(index) ?: return@mapNotNull null
        val address = origin(item.optString("address")) ?: return@mapNotNull null
        ServerProfile(address, item.optString("name").ifBlank { address }, item.opt("sealed") as? String)
    }.distinctBy { it.address }
}

private const val KEY_ALIAS = "shuku.pico.device-tokens"
private const val TRANSFORMATION = "AES/GCM/NoPadding"

private fun deviceKey(): SecretKey {
    val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (store.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    generator.init(KeyGenParameterSpec.Builder(KEY_ALIAS,
        KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .build())
    return generator.generateKey()
}

class ServerProfiles internal constructor(
    stored: String?, legacy: String?, private val persist: (String) -> Unit, private val key: () -> SecretKey
) {
    constructor(context: Context) : this(context.getSharedPreferences("shuku", Context.MODE_PRIVATE))

    private constructor(prefs: SharedPreferences) : this(
        prefs.getString("profiles", null), prefs.getString("server", null),
        { prefs.edit().putString("profiles", it).remove("server").apply() }, ::deviceKey
    )

    private val lock = Mutex()
    private val session = mutableMapOf<String, String>()
    var servers by mutableStateOf(loadProfiles(stored, legacy))
        private set

    private fun replace(next: List<ServerProfile>) {
        val items = JSONArray()
        for (profile in next) {
            items.put(JSONObject().put("address", profile.address).put("name", profile.name)
                .put("sealed", profile.ciphertext))
        }
        persist(items.toString())
        servers = next
    }

    // The origin is authenticated as well as the token. Moving ciphertext to another
    // entry must never authorize a request to that server.
    suspend fun token(address: String): String? = lock.withLock {
        val url = origin(address) ?: return@withLock null
        session[url]?.let { return@withLock it }
        val encoded = servers.find { it.address == url }?.ciphertext ?: return@withLock null
        val token = withContext(Dispatchers.IO) {
            runCatching {
                val payload = Base64.getDecoder().decode(encoded)
                val cipher = Cipher.getInstance(TRANSFORMATION)
                cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, payload, 0, 12))
                cipher.updateAAD(url.toByteArray())
                cipher.doFinal(payload, 12, payload.size - 12).decodeToString()
            }.getOrNull()
        }
        if (token != null) session[url] = token
        token
    }

    // Save only after the protected library request succeeds. If the keystore is
    // unavailable, keep working in memory and tell the caller that persistence failed.
    suspend fun save(address: String, name: String, token: String, rememberToken: Boolean = false): Boolean =
        lock.withLock {
            val url = requireNotNull(origin(address))
            val remember = rememberToken && token.isNotBlank()
            val encoded = if (!remember) null else withContext(Dispatchers.IO) {
                runCatching {
                    val cipher = Cipher.getInstance(TRANSFORMATION)
                    cipher.init(Cipher.ENCRYPT_MODE, key())
                    cipher.updateAAD(url.toByteArray())
                    check(cipher.iv.size == 12)
                    Base64.getEncoder().encodeToString(cipher.iv + cipher.doFinal(token.toByteArray()))
                }.getOrNull()
            }
            val profile = ServerProfile(url, name.trim().ifEmpty { url }, encoded)
            replace(listOf(profile) + servers.filterNot { it.address == url })
            if (token.isBlank()) session.remove(url) else session[url] = token
            !remember || encoded != null
        }

    suspend fun remove(address: String) = lock.withLock {
        val url = origin(address) ?: return@withLock
        replace(servers.filterNot { it.address == url })
        session.remove(url)
        Unit
    }
}
