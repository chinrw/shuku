package io.github.chinrw.shuku.pico

import javax.crypto.KeyGenerator
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.junit.Assert.*
import org.junit.Test

class ServerProfilesTest {
    private var stored: String? = null
    private val key = KeyGenerator.getInstance("AES").generateKey()

    private fun open(legacy: String? = null) = ServerProfiles(stored, legacy, { stored = it }) { key }

    @Test fun legacyServerAndQuickSwitchKeepOnlySessionTokensByDefault() = runBlocking {
        val profiles = open("http://COMICS:80/")
        assertEquals("http://comics/", profiles.servers.single().address)
        profiles.save("comics", "Volumes", "volume-secret")
        profiles.save("https://comics", "Shorts", "short-secret")
        assertEquals(listOf("Shorts", "Volumes"), profiles.servers.map { it.name })
        assertEquals("volume-secret", profiles.token("http://comics"))
        assertEquals("short-secret", profiles.token("https://comics"))
        assertNull(profiles.token("http://comics:3002"))
        assertFalse(stored!!.contains("-secret"))
        profiles.save("HTTP://COMICS:80", "Renamed", "volume-secret")
        val reopened = open()
        assertEquals(listOf("Renamed", "Shorts"), reopened.servers.map { it.name })
        assertNull(reopened.token("comics"))
        profiles.remove("comics")
        assertNull(profiles.token("comics"))
        assertEquals("Shorts", open().servers.single().name)
    }

    @Test fun rememberingAnOriginIsExplicitAndReversible() = runBlocking {
        val profiles = open()
        assertTrue(profiles.save("books:3002", "Books", "device-secret", rememberToken = true))
        assertTrue(profiles.servers.single().remembersToken)
        assertFalse(stored!!.contains("device-secret"))
        val reopened = open()
        assertEquals("device-secret", reopened.token("http://books:3002/"))
        reopened.save("books:3002", "Books", "new-secret", rememberToken = false)
        assertEquals("new-secret", reopened.token("books:3002"))
        assertFalse(open().servers.single().remembersToken)
        assertNull(open().token("books:3002"))
        reopened.save("books:3002", "Books", "", rememberToken = true)
        assertNull(reopened.token("books:3002"))
    }

    @Test fun changedAddressOrMissingDeviceKeyRequiresReentry() = runBlocking {
        open().save("books", "Books", "device-secret", true)
        val resetKey = KeyGenerator.getInstance("AES").generateKey()
        val restored = ServerProfiles(stored, null, { stored = it }) { resetKey }
        assertNull(restored.token("books"))
        assertEquals("Books", restored.servers.single().name)
        val entries = JSONArray(stored!!)
        entries.getJSONObject(0).put("address", "http://other/")
        stored = entries.toString()
        assertNull(open().token("other"))
        val unavailable = ServerProfiles(stored, null, { stored = it }) { error("No keystore") }
        assertFalse(unavailable.save("other", "Other", "temporary-secret", true))
        assertEquals("temporary-secret", unavailable.token("other"))
        assertFalse(stored!!.contains("temporary-secret"))
        assertNull(open().token("other"))
    }

    @Test fun concurrentSavesDoNotDropOtherServers() = runBlocking {
        val profiles = open()
        (1..5).map { i ->
            launch(Dispatchers.Default) { profiles.save("books:${3000 + i}", "Shelf $i", "secret-$i", true) }
        }.joinAll()
        val reopened = open()
        assertEquals(5, reopened.servers.size)
        for (i in 1..5) assertEquals("secret-$i", reopened.token("books:${3000 + i}"))
    }
}
