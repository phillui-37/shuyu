package xyz.kgyproduction.shuyu.externalwebview

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Message
import android.provider.OpenableColumns
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.Locale
import java.util.UUID
import java.lang.ref.WeakReference

@InvokeArg
class OpenArgs {
    var url: String = ""
    var headerHeightLogical: Double = 48.0
}

@InvokeArg
class SetVisibleArgs {
    var visible: Boolean = true
    var headerHeightLogical: Double = 48.0
}

@InvokeArg
class EvalJsArgs {
    var script: String = ""
    var timeoutMs: Long = 10_250
}

@InvokeArg
class BackResultArgs {
    var requestId: Int = 0
    var handled: Boolean = false
    var accepted: Boolean = false
}

@InvokeArg
class SetReadingModeArgs {
    var reading: Boolean = false
}

@InvokeArg
class OpenExternalUrlArgs {
    var url: String = ""
}

@TauriPlugin
class ExternalWebViewPlugin(private val activity: Activity) : Plugin(activity) {
    companion object {
        private const val MAX_INCOMING_BOOK_BYTES = 512L * 1024L * 1024L

        private val intentLock = Any()
        private var active: WeakReference<ExternalWebViewPlugin>? = null
        private var jsListenerReady = false
        private var pendingOpenFile: Pair<String, String>? = null

        fun forActivity(activity: Activity): ExternalWebViewPlugin? =
            active?.get()?.takeIf { it.activity === activity }

        fun handleIncomingIntent(activity: Activity, intent: Intent?) {
            if (intent == null) return
            val uri: Uri = when (intent.action) {
                Intent.ACTION_VIEW -> intent.data ?: return
                Intent.ACTION_SEND -> {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
                    } else {
                        @Suppress("DEPRECATION")
                        intent.getParcelableExtra(Intent.EXTRA_STREAM)
                    } ?: return
                }
                else -> return
            }
            val scheme = uri.scheme?.lowercase(Locale.ROOT)
            if (scheme != "content" && scheme != "file") return

            val appCtx = activity.applicationContext
            val explicitMime = intent.type?.lowercase(Locale.ROOT)
            Thread {
                try {
                    val resolver = appCtx.contentResolver
                    val resolvedMime = (explicitMime?.takeIf { it != "*/*" && it != "application/octet-stream" }
                        ?: resolver.getType(uri)?.lowercase(Locale.ROOT))
                    val displayName = queryDisplayName(resolver, uri)
                    val ext = detectBookExtension(displayName, resolvedMime, uri) ?: return@Thread
                    val safeFileName = buildSafeDisplayName(displayName, ext)

                    val importDir = File(appCtx.dataDir, "imported-books")
                    if (!importDir.exists()) importDir.mkdirs()
                    val tmpFile = File(importDir, "incoming-${UUID.randomUUID()}.$ext.part")

                    val shaHex = try {
                        val digest = MessageDigest.getInstance("SHA-256")
                        var totalBytes = 0L
                        resolver.openInputStream(uri)?.use { input ->
                            FileOutputStream(tmpFile).use { output ->
                                val buf = ByteArray(64 * 1024)
                                while (true) {
                                    val n = input.read(buf)
                                    if (n <= 0) break
                                    totalBytes += n
                                    if (totalBytes > MAX_INCOMING_BOOK_BYTES) {
                                        throw IllegalStateException("Incoming book exceeds 512 MiB limit")
                                    }
                                    digest.update(buf, 0, n)
                                    output.write(buf, 0, n)
                                }
                            }
                        } ?: return@Thread
                        if (totalBytes == 0L) {
                            tmpFile.delete()
                            return@Thread
                        }
                        digest.digest().joinToString("") { "%02x".format(it) }
                    } catch (err: Exception) {
                        tmpFile.delete()
                        throw err
                    }

                    val destFile = File(importDir, "$shaHex.$ext")
                    if (destFile.exists()) {
                        tmpFile.delete()
                    } else if (!tmpFile.renameTo(destFile)) {
                        tmpFile.copyTo(destFile, overwrite = true)
                        tmpFile.delete()
                    }

                    val pluginToNotify: ExternalWebViewPlugin? = synchronized(intentLock) {
                        val current = active?.get()
                        if (jsListenerReady && current != null) {
                            current
                        } else {
                            pendingOpenFile = Pair(destFile.absolutePath, safeFileName)
                            null
                        }
                    }
                    pluginToNotify?.emitIncomingOpenFile(destFile.absolutePath, safeFileName)
                } catch (_: Exception) {
                    // Ignore unreadable or unsupported external URIs safely.
                }
            }.start()
        }

        private fun queryDisplayName(resolver: android.content.ContentResolver, uri: Uri): String? {
            if (uri.scheme.equals("content", ignoreCase = true)) {
                try {
                    resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                        if (cursor.moveToFirst()) {
                            val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                            if (idx >= 0) {
                                val name = cursor.getString(idx)?.trim()
                                if (!name.isNullOrEmpty()) return name
                            }
                        }
                    }
                } catch (_: Exception) {
                    // Fall back to URI lastPathSegment below.
                }
            }
            return uri.lastPathSegment?.substringAfterLast('/')?.trim()?.takeIf { it.isNotEmpty() }
        }

        private fun detectBookExtension(displayName: String?, mime: String?, uri: Uri): String? {
            val nameExt = displayName?.substringAfterLast('.', "")?.lowercase(Locale.ROOT)
            if (nameExt == "epub" || nameExt == "pdf") return nameExt
            val segExt = uri.lastPathSegment?.substringAfterLast('.', "")?.lowercase(Locale.ROOT)
            if (segExt == "epub" || segExt == "pdf") return segExt
            return when (mime) {
                "application/epub+zip" -> "epub"
                "application/pdf" -> "pdf"
                else -> null
            }
        }

        private fun buildSafeDisplayName(rawName: String?, ext: String): String {
            val cleaned = rawName
                ?.replace('/', '_')
                ?.replace('\\', '_')
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
                ?: "book.$ext"
            return if (cleaned.lowercase(Locale.ROOT).endsWith(".$ext")) cleaned else "$cleaned.$ext"
        }
    }

    private var mainWebView: WebView? = null
    private var readingMode = false
    private var safeTopPx = 0
    private var safeRightPx = 0
    private var safeBottomPx = 0
    private var safeLeftPx = 0

    override fun load(webView: WebView) {
        synchronized(intentLock) {
            active = WeakReference(this)
            jsListenerReady = false
        }
        mainWebView = webView
        activity.runOnUiThread {
            val content = activity.findViewById<View>(android.R.id.content)
            if (content != null) {
                ViewCompat.setOnApplyWindowInsetsListener(content) { _, insets ->
                    pushSafeAreaInsets(insets)
                    insets
                }
            }
            applySystemBars()
        }
    }

    private fun emitIncomingOpenFile(path: String, fileName: String) {
        activity.runOnUiThread {
            trigger("app-open-local-file", JSObject().apply {
                put("path", path)
                put("fileName", fileName)
            })
        }
    }

    @Command
    fun takePendingOpenFile(invoke: Invoke) {
        val pending = synchronized(intentLock) {
            jsListenerReady = true
            val item = pendingOpenFile
            pendingOpenFile = null
            item
        }
        val ret = JSObject()
        if (pending != null) {
            ret.put("path", pending.first)
            ret.put("fileName", pending.second)
        }
        invoke.resolve(ret)
    }

    private fun pushSafeAreaInsets(insets: WindowInsetsCompat) {
        val sys = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
        val cutout = insets.getInsets(WindowInsetsCompat.Type.displayCutout())
        val nav = insets.getInsets(WindowInsetsCompat.Type.navigationBars())
        val topPx = if (readingMode) cutout.top else sys.top
        val rightPx = maxOf(sys.right, cutout.right)
        val bottomPx = maxOf(nav.bottom, cutout.bottom)
        val leftPx = maxOf(sys.left, cutout.left)

        safeTopPx = topPx
        safeRightPx = rightPx
        safeBottomPx = bottomPx
        safeLeftPx = leftPx

        val density = activity.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
        val topDp = topPx / density
        val rightDp = rightPx / density
        val bottomDp = bottomPx / density
        val leftDp = leftPx / density
        val topCss = String.format(Locale.US, "%.2fpx", topDp)
        val rightCss = String.format(Locale.US, "%.2fpx", rightDp)
        val bottomCss = String.format(Locale.US, "%.2fpx", bottomDp)
        val leftCss = String.format(Locale.US, "%.2fpx", leftDp)

        val script = """
            (() => {
              const root = document.documentElement;
              if (!root) return;
              root.style.setProperty('--safe-top', '$topCss');
              root.style.setProperty('--safe-right', '$rightCss');
              root.style.setProperty('--safe-bottom', '$bottomCss');
              root.style.setProperty('--safe-left', '$leftCss');
              root.dataset.nativeSafeArea = 'true';
            })();
        """.trimIndent()
        mainWebView?.evaluateJavascript(script, null)
        trigger("app-safe-area-changed", JSObject().apply {
            put("top", topDp.toDouble())
            put("right", rightDp.toDouble())
            put("bottom", bottomDp.toDouble())
            put("left", leftDp.toDouble())
        })
        webView?.let { attach(it) }
    }

    fun applySystemBars() {
        activity.runOnUiThread {
            val window = activity.window
            val controller = WindowCompat.getInsetsController(window, window.decorView)
            controller.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            if (readingMode) {
                controller.hide(WindowInsetsCompat.Type.statusBars())
            } else {
                controller.show(WindowInsetsCompat.Type.statusBars())
            }
            val content = activity.findViewById<View>(android.R.id.content) ?: window.decorView
            ViewCompat.requestApplyInsets(content)
            ViewCompat.getRootWindowInsets(content)?.let { pushSafeAreaInsets(it) }
        }
    }

    @Command
    fun setReadingMode(invoke: Invoke) {
        val args = invoke.parseArgs(SetReadingModeArgs::class.java)
        activity.runOnUiThread {
            readingMode = args.reading
            applySystemBars()
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun getBatteryStatus(invoke: Invoke) {
        try {
            val intent = activity.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            var levelPercent: Int? = null
            var charging: Boolean? = null
            if (intent != null) {
                val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
                if (level >= 0 && scale > 0) {
                    levelPercent = ((level * 100) / scale).coerceIn(0, 100)
                }
                val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                charging = when (status) {
                    BatteryManager.BATTERY_STATUS_CHARGING,
                    BatteryManager.BATTERY_STATUS_FULL -> true
                    BatteryManager.BATTERY_STATUS_DISCHARGING,
                    BatteryManager.BATTERY_STATUS_NOT_CHARGING -> false
                    else -> null
                }
            }
            if (levelPercent == null) {
                val bm = activity.getSystemService(Context.BATTERY_SERVICE) as? BatteryManager
                val cap = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) ?: Int.MIN_VALUE
                if (cap in 0..100) {
                    levelPercent = cap
                }
            }
            val result = JSObject()
            if (levelPercent != null) result.put("levelPercent", levelPercent) else result.put("levelPercent", JSONObject.NULL)
            if (charging != null) result.put("charging", charging) else result.put("charging", JSONObject.NULL)
            invoke.resolve(result)
        } catch (_: Exception) {
            invoke.resolve(JSObject().apply {
                put("levelPercent", JSONObject.NULL)
                put("charging", JSONObject.NULL)
            })
        }
    }

    @Command
    fun openExternalUrl(invoke: Invoke) {
        val args = invoke.parseArgs(OpenExternalUrlArgs::class.java)
        val trimmed = args.url.trim()
        if (!trimmed.startsWith("https://", ignoreCase = true)) {
            invoke.reject("Only HTTPS URLs may be opened externally")
            return
        }
        activity.runOnUiThread {
            try {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(trimmed)).apply {
                    addCategory(Intent.CATEGORY_BROWSABLE)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                activity.startActivity(intent)
                invoke.resolve(JSObject())
            } catch (err: Exception) {
                invoke.reject(err.message ?: "Failed to open external URL")
            }
        }
    }

    private var nextBackId = 0
    private data class PendingBack(val id: Int, val timeout: Runnable)
    private var pendingBack: PendingBack? = null
    private var foreground = true

    private fun completeBack(id: Int, handled: Boolean) {
        val pending = pendingBack ?: return
        if (pending.id != id) return
        pendingBack = null
        handler.removeCallbacks(pending.timeout)
        if (!handled && foreground) activity.moveTaskToBack(true)
    }

    fun requestBack(): Boolean {
        if (pendingBack != null) return true
        if (!hasListener("app-back-requested")) return false
        val id = ++nextBackId
        val timeout = Runnable { completeBack(id, handled = false) }
        pendingBack = PendingBack(id, timeout)
        handler.postDelayed(timeout, 1_500L)
        trigger("app-back-requested", JSObject().apply { put("requestId", id) })
        return true
    }

    fun lifecycle(state: String) {
        when (state) {
            "paused" -> {
                foreground = false
                pendingBack?.let { completeBack(it.id, handled = true) }
            }
            "resumed" -> foreground = true
            "resized" -> webView?.let { attach(it) }
        }
        trigger("app-lifecycle-state", JSObject().apply { put("state", state) })
    }

    @Command
    fun goBack(invoke: Invoke) {
        activity.runOnUiThread {
            val view = webView
            val handled = view != null && view.visibility == View.VISIBLE && view.canGoBack()
            if (handled) view?.goBack()
            invoke.resolve(JSObject().apply { put("handled", handled) })
        }
    }

    @Command
    fun notifyBackUnhandled(invoke: Invoke) {
        val args = invoke.parseArgs(BackResultArgs::class.java)
        activity.runOnUiThread {
            if (args.accepted) {
                pendingBack?.takeIf { it.id == args.requestId }?.let {
                    handler.removeCallbacks(it.timeout)
                }
            } else {
                completeBack(args.requestId, args.handled)
            }
            invoke.resolve(JSObject())
        }
    }

    private var webView: WebView? = null
    private var headerHeight = 48.0
    private data class PendingEval(val invoke: Invoke, val timeout: Runnable)

    // Serialize registration and every completion path on the main looper.
    private val handler = Handler(Looper.getMainLooper())
    private val pendingEvals = mutableMapOf<String, PendingEval>()

    private fun takeEval(reqId: String): Invoke? {
        val pending = pendingEvals.remove(reqId) ?: return null
        handler.removeCallbacks(pending.timeout)
        return pending.invoke
    }

    private fun rejectPendingEvals(reason: String) {
        for (reqId in pendingEvals.keys.toList()) {
            takeEval(reqId)?.reject(reason)
        }
    }

    private inner class ShuyuJsBridge {
        @JavascriptInterface
        fun postResult(reqId: String, ok: Boolean, payload: String) {
            handler.post {
                val invoke = takeEval(reqId) ?: return@post
                if (ok) {
                    invoke.resolve(JSObject().apply { put("value", payload) })
                } else {
                    invoke.reject(payload)
                }
            }
        }
    }

    private fun dpToPx(dp: Double): Int =
        (dp * activity.resources.displayMetrics.density + 0.5).toInt()

    @SuppressLint("SetJavaScriptEnabled")
    private fun ensureWebView(): WebView {
        webView?.let { return it }
        val view = WebView(activity)
        view.setBackgroundColor(Color.WHITE)
        view.settings.javaScriptEnabled = true
        view.settings.domStorageEnabled = true
        view.settings.databaseEnabled = true
        view.settings.javaScriptCanOpenWindowsAutomatically = true
        view.settings.setSupportMultipleWindows(true)
        view.settings.userAgentString = view.settings.userAgentString
            .replace("; wv", "")
            .replace(Regex("""\bVersion/\d+(?:\.\d+)*\s*"""), "")
        view.addJavascriptInterface(ShuyuJsBridge(), "__ShuyuAndroidBridge")
        CookieManager.getInstance().setAcceptCookie(true)
        CookieManager.getInstance().setAcceptThirdPartyCookies(view, true)
        view.addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
            override fun onViewAttachedToWindow(view: View) = Unit

            override fun onViewDetachedFromWindow(view: View) {
                if (webView === view) rejectPendingEvals("External WebView detached")
            }
        })
        view.webChromeClient = object : WebChromeClient() {
            override fun onCreateWindow(
                view: WebView?,
                isDialog: Boolean,
                isUserGesture: Boolean,
                resultMsg: Message?,
            ): Boolean {
                val hostView = view ?: return false
                val transport = resultMsg?.obj as? WebView.WebViewTransport ?: return false
                val popup = WebView(activity)
                var handled = false
                fun finishPopup(target: String?) {
                    if (handled) return
                    handled = true
                    val url = target?.trim()
                    if (!url.isNullOrEmpty() && (url.startsWith("https://", ignoreCase = true) || url.startsWith("http://", ignoreCase = true))) {
                        hostView.post {
                            if (webView === hostView) hostView.loadUrl(url)
                        }
                    }
                    popup.post {
                        popup.stopLoading()
                        popup.destroy()
                    }
                }
                handler.postDelayed({ finishPopup(null) }, 5_000L)
                popup.webViewClient = object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                        finishPopup(request?.url?.toString())
                        return true
                    }

                    override fun onPageStarted(view: WebView?, url: String?, favicon: android.graphics.Bitmap?) {
                        finishPopup(url)
                    }
                }
                transport.webView = popup
                resultMsg.sendToTarget()
                return true
            }

            override fun onPermissionRequest(request: PermissionRequest?) {
                if (request == null) return
                val isHttps = request.origin?.scheme.equals("https", ignoreCase = true)
                val protectedMedia = request.resources
                    .filter { it == PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID }
                    .toTypedArray()
                if (isHttps && protectedMedia.isNotEmpty()) {
                    request.grant(protectedMedia)
                } else {
                    request.deny()
                }
            }
        }
        view.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                val scheme = request?.url?.scheme?.lowercase(Locale.ROOT) ?: return false
                return scheme !in setOf("http", "https", "about", "blob", "data")
            }

            override fun onPageStarted(view: WebView, url: String, favicon: android.graphics.Bitmap?) {
                if (webView !== view) return
                rejectPendingEvals("External WebView navigated")
                trigger("external-reader-navigated", JSObject().apply {
                    put("url", url)
                    put("phase", "started")
                })
            }

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                if (webView === view) {
                    rejectPendingEvals("External WebView renderer exited")
                    webView = null
                }
                (view.parent as? ViewGroup)?.removeView(view)
                view.destroy()
                return true
            }

            override fun onPageFinished(view: WebView, url: String) {
                CookieManager.getInstance().flush()
                trigger("external-reader-navigated", JSObject().apply {
                    put("url", url)
                    put("pageTitle", view.title ?: JSONObject.NULL)
                    put("phase", "finished")
                })
            }

            override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
                trigger("external-reader-navigated", JSObject().apply {
                    put("url", url)
                    put("pageTitle", view.title ?: JSONObject.NULL)
                })
            }
        }
        webView = view
        return view
    }

    private fun attach(view: WebView) {
        val parent = activity.findViewById<FrameLayout>(android.R.id.content)
        val params = FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT
        ).apply {
            topMargin = safeTopPx + dpToPx(headerHeight)
            rightMargin = safeRightPx
            bottomMargin = safeBottomPx
            leftMargin = safeLeftPx
        }
        if (view.parent === parent) {
            view.layoutParams = params
        } else {
            (view.parent as? ViewGroup)?.removeView(view)
            parent.addView(view, params)
        }
    }

    @Command
    fun currentUrl(invoke: Invoke) {
        activity.runOnUiThread {
            val current = webView?.url
            invoke.resolve(JSObject().apply {
                put("value", current ?: JSONObject.NULL)
            })
        }
    }

    @Command
    fun open(invoke: Invoke) {
        val args = invoke.parseArgs(OpenArgs::class.java)
        headerHeight = if (args.headerHeightLogical > 0.0) args.headerHeightLogical else 48.0
        activity.runOnUiThread {
            val view = ensureWebView()
            attach(view)
            view.visibility = View.VISIBLE
            if (view.url != args.url) {
                view.loadUrl(args.url)
            }
            invoke.resolve(JSObject().apply { put("value", args.url) })
        }
    }

    @Command
    fun setVisible(invoke: Invoke) {
        val args = invoke.parseArgs(SetVisibleArgs::class.java)
        if (args.headerHeightLogical > 0.0) {
            headerHeight = args.headerHeightLogical
        }
        activity.runOnUiThread {
            webView?.let { view ->
                if (args.visible) {
                    attach(view)
                    view.visibility = View.VISIBLE
                } else {
                    view.visibility = View.INVISIBLE
                }
            }
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun close(invoke: Invoke) {
        activity.runOnUiThread {
            rejectPendingEvals("External WebView closed")
            CookieManager.getInstance().flush()
            webView?.let { view ->
                (view.parent as? ViewGroup)?.removeView(view)
                view.stopLoading()
                view.destroy()
            }
            webView = null
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun evalJs(invoke: Invoke) {
        val args = invoke.parseArgs(EvalJsArgs::class.java)
        activity.runOnUiThread {
            val view = webView
            if (view == null || !view.isAttachedToWindow) {
                invoke.reject("External WebView is not attached")
            } else {
                val reqId = UUID.randomUUID().toString()
                val timeout = Runnable { takeEval(reqId)?.reject("Timed out waiting for Android WebView script result") }
                pendingEvals[reqId] = PendingEval(invoke, timeout)
                handler.postDelayed(timeout, args.timeoutMs)
                val escapedId = JSONObject.quote(reqId)
                val wrapped = """
                    (async () => {
                      try {
                        const __v = await (
                          ${args.script}
                        );
                        window.__ShuyuAndroidBridge.postResult($escapedId, true, JSON.stringify(__v));
                      } catch (__e) {
                        window.__ShuyuAndroidBridge.postResult($escapedId, false, String(__e && __e.message ? __e.message : __e));
                      }
                    })();
                """.trimIndent()
                try {
                    view.evaluateJavascript(wrapped, null)
                } catch (error: RuntimeException) {
                    takeEval(reqId)?.reject(error.message ?: "Could not evaluate Android WebView script")
                }
            }
        }
    }
}
