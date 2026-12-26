package com.app.xihe_app

import android.os.Bundle
import android.net.wifi.WifiManager
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  private var discoveryEnabled = false
  private var foreground = false
  private var multicast: WifiManager.MulticastLock? = null

  private fun updateDiscovery() {
    if (!foreground || !discoveryEnabled) {
      multicast?.let { if (it.isHeld) it.release() }
      return
    }
    if (multicast == null) {
      multicast = applicationContext.getSystemService(WifiManager::class.java)
        ?.createMulticastLock("Xihe:mDNS")?.apply { setReferenceCounted(false) }
    }
    multicast?.let { if (!it.isHeld) it.acquire() }
  }

  override fun onResume() {
    super.onResume()
    foreground = true
    updateDiscovery()
  }

  override fun onPause() {
    foreground = false
    updateDiscovery()
    super.onPause()
  }

  @androidx.annotation.Keep
  fun setXiheDiscovery(enabled: Boolean) {
    runOnUiThread {
      discoveryEnabled = enabled
      updateDiscovery()
    }
  }

  @androidx.annotation.Keep
  fun requestXiheNetwork() {
    val permission = "android.permission.ACCESS_LOCAL_NETWORK"
    if (android.os.Build.VERSION.SDK_INT >= 37 &&
        checkSelfPermission(permission) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
      requestPermissions(arrayOf(permission), 7401)
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Keep the WebView and its sibling camera preview inside the same usable area.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val bars = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      insets
    }
  }
}
