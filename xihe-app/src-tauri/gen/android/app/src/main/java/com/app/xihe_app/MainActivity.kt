package com.app.xihe_app

import android.os.Bundle
import android.net.wifi.WifiManager
import androidx.activity.enableEdgeToEdge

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
  }
}
