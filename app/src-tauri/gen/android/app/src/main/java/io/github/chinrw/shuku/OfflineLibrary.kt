package io.github.chinrw.shuku

import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URI
import java.security.MessageDigest
import java.util.Locale
import java.util.UUID
import java.util.concurrent.CancellationException

data class OfflineBook(
    val serverId: String,
    val archiveId: Long,
    val title: String,
    val pageCount: Int,
    val serverName: String,
)

class OfflineLibrary(filesDir: File) {
    private val root = File(filesDir, "offline-books")

    companion object {
        // 同进程可有多个 Activity。临时目录只在进程首次打开书架时清理，不能删掉另一个下载。
        private val initialized = mutableSetOf<File>()
        private val publication = Any()
        private val ARCHIVE_DETAIL_PATH = Regex("^/api/archives/[1-9][0-9]*$")
    }

    init {
        synchronized(publication) {
            if (initialized.add(root)) {
                root.listFiles()?.filter { it.name.startsWith(".download-") || it.name.startsWith(".remove-") }
                    ?.forEach { it.deleteRecursively() }
            }
        }
    }

    // 保存项可换地址；另一台服务器可能恰好用了相同的归档 ID。
    private fun serverKey(id: String, base: URI): String {
        val source = "$id\u0000${base.scheme.lowercase(Locale.ROOT)}://${base.host.lowercase(Locale.ROOT)}:${port(base)}"
        return MessageDigest.getInstance("SHA-256").digest(source.toByteArray(Charsets.UTF_8))
            .joinToString("") { "%02x".format(it) }
    }

    private fun directory(key: String, archiveId: Long): File {
        require(key.matches(Regex("[0-9a-f]{64}"))) { "离线书库标识无效" }
        return File(root, "$key-$archiveId")
    }

    private fun manifest(dir: File) = JSONObject(File(dir, "book.json").readText())

    private fun readBook(dir: File): OfflineBook {
        val json = manifest(dir)
        return OfflineBook(
            json.getString("serverId"), json.getLong("archiveId"), json.getString("title"),
            json.getJSONArray("pages").length(), json.getString("serverName"),
        )
    }

    fun books(): List<OfflineBook> = synchronized(publication) {
        root.listFiles()?.filter { it.isDirectory && !it.name.startsWith(".") }
            ?.map(::readBook)?.sortedWith(compareBy({ it.serverName }, { it.title })) ?: emptyList()
    }

    fun page(book: OfflineBook, index: Int): File {
        require(index in 0 until book.pageCount) { "页码超出范围" }
        val dir = directory(book.serverId, book.archiveId)
        val extension = manifest(dir).getJSONArray("pages").getString(index)
        return File(dir, "$index.$extension")
    }

    fun remove(book: OfflineBook, onRemoved: () -> Unit = {}) {
        val removed = synchronized(publication) {
            val dir = directory(book.serverId, book.archiveId)
            if (!dir.exists()) {
                onRemoved()
                return
            }
            val trash = File(root, ".remove-${UUID.randomUUID()}")
            if (!dir.renameTo(trash)) throw IOException("不能移除离线卷")
            trash
        }
        onRemoved()
        if (!removed.deleteRecursively()) throw IOException("不能清理离线卷的文件")
    }

    fun download(
        serverId: String,
        serverName: String,
        origin: String,
        archiveId: Long,
        token: String?,
        onProgress: (Int, Int) -> Unit,
    ): OfflineBook {
        require(serverId.isNotBlank() && archiveId > 0) { "书库或归档 ID 无效" }
        val base = URI(origin)
        require((base.scheme.equals("http", true) || base.scheme.equals("https", true)) && base.host != null && base.userInfo == null &&
            base.rawPath in listOf("", "/") && base.rawQuery == null && base.rawFragment == null) { "书库地址无效" }
        val key = serverKey(serverId, base)
        val destination = directory(key, archiveId)
        synchronized(publication) {
            if (destination.isDirectory) return readBook(destination)
        }
        if (!root.isDirectory && !root.mkdirs() && !root.isDirectory) throw IOException("不能创建离线书架")
        val stage = File(root, ".download-${UUID.randomUUID()}")
        if (!stage.mkdir()) throw IOException("不能创建下载目录")
        var staleAlias: File? = null
        try {
            checkCancelled()
            val detail = json(base.resolve("/api/archives/$archiveId"), token, archiveBase = base)
            val canonicalId = detail.getLong("id")
            require(canonicalId > 0) { "归档 ID 无效" }
            val target = directory(key, canonicalId)
            if (canonicalId != archiveId) {
                synchronized(publication) {
                    if (target.isDirectory) {
                        staleAlias = trashAlias(destination)
                        return readBook(target)
                    }
                }
            }
            val prefix = "/api/archives/$canonicalId/pages"
            val pages = json(base.resolve(prefix), token).getJSONArray("pages")
            val total = pages.length()
            require(total > 0 && total == detail.getInt("page_count")) { "页面清单为空或已变化" }
            val extensions = JSONArray()
            onProgress(0, total)
            for (index in 0 until total) {
                checkCancelled()
                val entry = pages.getJSONObject(index)
                extensions.put(downloadPage(stage, base, "$prefix/$index", index, entry, token))
                onProgress(index + 1, total)
            }
            val book = OfflineBook(key, canonicalId, detail.getString("title"), total, serverName)
            File(stage, "book.json").writeText(JSONObject().apply {
                put("serverId", key)
                put("archiveId", canonicalId)
                put("serverName", serverName)
                put("title", book.title)
                put("pages", extensions)
            }.toString())
            return synchronized(publication) {
                checkCancelled()
                // 同一卷的两个下载先完成的获胜，任何时刻书架都不会指向半本书。
                val published = if (target.isDirectory) {
                    readBook(target)
                } else {
                    if (!stage.renameTo(target)) throw IOException("不能保存离线卷")
                    book
                }
                if (canonicalId != archiveId) staleAlias = trashAlias(destination)
                published
            }
        } finally {
            if (stage.exists()) stage.deleteRecursively()
            staleAlias?.let { if (it.exists()) it.deleteRecursively() }
        }
    }

    private fun trashAlias(alias: File): File? {
        if (!alias.isDirectory) return null
        val trash = File(root, ".remove-${UUID.randomUUID()}")
        return if (alias.renameTo(trash)) trash else null
    }

    private fun checkCancelled() {
        if (Thread.currentThread().isInterrupted) throw CancellationException("已取消下载")
    }

    private fun port(uri: URI): Int = when {
        uri.port >= 0 -> uri.port
        uri.scheme.equals("https", true) -> 443
        else -> 80
    }

    private fun pageUrl(base: URI, supplied: String, path: String): URI {
        val url = base.resolve(supplied)
        // 令牌只能交给选定的书库，不能从清单中的任意路径或跳转下载。
        require(url.scheme.equals(base.scheme, true) && url.host.equals(base.host, ignoreCase = true) &&
            port(url) == port(base) && url.userInfo == null && url.rawFragment == null &&
            url.rawPath == path && url.rawQuery.orEmpty().split('&').any { it.startsWith("v=") && it.length > 2 }) {
            "页面不是书库内带版本的图片地址"
        }
        return url
    }

    private fun downloadPage(stage: File, base: URI, path: String, index: Int, entry: JSONObject, token: String?): String {
        if (entry.optBoolean("broken")) throw IOException("第 ${index + 1} 页已损坏")
        val url = pageUrl(base, entry.getString("url"), path)
        val original = request(url, token) { connection ->
            val extension = when (connection.contentType.orEmpty().substringBefore(';').trim()) {
                "image/jpeg" -> "jpg"
                "image/png" -> "png"
                "image/gif" -> "gif"
                "image/webp" -> "webp"
                "image/bmp", "image/x-ms-bmp" -> "bmp"
                "image/avif", "image/jxl" -> return@request null
                else -> throw IOException("第 ${index + 1} 页没有返回图片")
            }
            copyPage(connection, File(stage, "$index.$extension"), entry.getLong("size"), index)
            extension
        }
        if (original != null) return original
        // 旧 Android 无法解 AVIF，系统解码器也不保证支持 JXL。服务端只在比原图窄时转 JPEG；
        // 小图使用始终转 JPEG 的缩略图接口。转码后的大小与清单中的原始字节数不同。
        val width = listOf(2160, 1440, 1080, 720).firstOrNull { it < entry.getInt("width") }
        val jpegUrl = if (width == null) {
            pageUrl(base, entry.getString("thumbnail_url"), "$path/thumbnail")
        } else {
            URI("$url&w=$width")
        }
        checkCancelled()
        request(jpegUrl, token) { connection ->
            if (connection.contentType.orEmpty().substringBefore(';').trim() != "image/jpeg")
                throw IOException("第 ${index + 1} 页不能转换为 JPEG")
            copyPage(connection, File(stage, "$index.jpg"), connection.contentLengthLong, index)
        }
        return "jpg"
    }

    private fun copyPage(connection: HttpURLConnection, file: File, expected: Long, index: Int) {
        connection.inputStream.use { input ->
            file.outputStream().buffered().use { output ->
                val buffer = ByteArray(32 * 1024)
                var written = 0L
                while (true) {
                    checkCancelled()
                    val count = input.read(buffer)
                    if (count == -1) break
                    written += count
                    if (expected >= 0 && written > expected) throw IOException("第 ${index + 1} 页大小不符")
                    output.write(buffer, 0, count)
                }
                if (written == 0L || (expected >= 0 && written != expected)) throw IOException("第 ${index + 1} 页没有下完整")
            }
        }
    }

    private fun json(url: URI, token: String?, archiveBase: URI? = null): JSONObject =
        request(url, token, archiveBase) { connection ->
            connection.inputStream.bufferedReader(Charsets.UTF_8).use { JSONObject(it.readText()) }
        }

    private fun isSafeArchiveRedirect(base: URI, next: URI): Boolean =
        next.scheme.equals(base.scheme, true) &&
            next.host.equals(base.host, ignoreCase = true) &&
            port(next) == port(base) &&
            next.userInfo == null &&
            next.rawQuery == null &&
            next.rawFragment == null &&
            ARCHIVE_DETAIL_PATH.matches(next.rawPath.orEmpty())

    private fun <T> request(
        url: URI,
        token: String?,
        archiveBase: URI? = null,
        read: (HttpURLConnection) -> T,
    ): T {
        var current = url
        var hops = 0
        while (true) {
            val connection = current.toURL().openConnection() as HttpURLConnection
            var followNext: URI? = null
            try {
                connection.instanceFollowRedirects = false
                connection.connectTimeout = 10_000
                connection.readTimeout = 20_000
                if (!token.isNullOrEmpty()) connection.setRequestProperty("Authorization", "Bearer $token")
                val status = connection.responseCode
                if (archiveBase != null && (status == 307 || status == 308)) {
                    if (hops >= 2) throw IOException("书库跳转次数过多")
                    val location = connection.getHeaderField("Location") ?: throw IOException("书库返回 HTTP $status")
                    val next = current.resolve(location)
                    require(isSafeArchiveRedirect(archiveBase, next)) { "拒绝非归档或跨源重定向" }
                    hops++
                    followNext = next
                } else {
                    if (status != HttpURLConnection.HTTP_OK) throw IOException("书库返回 HTTP $status")
                    return read(connection)
                }
            } finally {
                connection.disconnect()
            }
            current = followNext ?: break
        }
        throw IOException("书库跳转异常")
    }
}
