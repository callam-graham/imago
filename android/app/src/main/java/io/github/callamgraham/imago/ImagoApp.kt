package io.github.callamgraham.imago

import android.app.Application
import android.content.Context
import coil3.ImageLoader
import coil3.SingletonImageLoader
import coil3.network.okhttp.OkHttpNetworkFetcherFactory
import java.security.KeyStore
import okhttp3.OkHttpClient
import uniffi.imago_ffi.Imago

class ImagoApp : Application(), SingletonImageLoader.Factory {
    /** The Rust core. Everything that is not Android happens in there. */
    val imago: Imago by lazy { Imago(filesDir.resolve("imago").path, trusted()) }

    override fun onCreate() {
        super.onCreate()
        if (Settings(this).backUp) BackupWorker.schedule(this)
    }

    /** What the phone trusts, with what its owner has added. */
    private fun trusted(): List<ByteArray> {
        val store = KeyStore.getInstance("AndroidCAStore").apply { load(null) }
        return store.aliases().toList().mapNotNull { store.getCertificate(it)?.encoded }
    }

    /** Pictures come from the server, with the session's token, and nowhere else. */
    override fun newImageLoader(context: Context): ImageLoader {
        val http = OkHttpClient.Builder().addInterceptor { chain ->
            val connection = imago.connection()
            val request = chain.request()
            val ours = connection != null && request.url.toString().startsWith(connection.address + "/")
            chain.proceed(
                if (ours) request.newBuilder().header("Authorization", "Bearer ${connection!!.token}").build()
                else request
            )
        }.build()
        return ImageLoader.Builder(context)
            .components { add(OkHttpNetworkFetcherFactory(callFactory = { http })) }
            .build()
    }
}

/** What is chosen on this phone. */
class Settings(context: Context) {
    private val stored = context.getSharedPreferences("settings", Context.MODE_PRIVATE)

    var backUp: Boolean
        get() = stored.getBoolean("back_up", false)
        set(value) = stored.edit().putBoolean("back_up", value).apply()

    /** Screenshots, downloads and what other apps save, as well as the camera's photos. */
    var allFolders: Boolean
        get() = stored.getBoolean("all_folders", false)
        set(value) = stored.edit().putBoolean("all_folders", value).apply()

    var mobileData: Boolean
        get() = stored.getBoolean("mobile_data", false)
        set(value) = stored.edit().putBoolean("mobile_data", value).apply()
}
