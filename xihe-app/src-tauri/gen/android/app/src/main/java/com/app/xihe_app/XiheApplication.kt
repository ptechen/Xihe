package com.app.xihe_app

import android.app.Application
import androidx.camera.camera2.Camera2Config
import androidx.camera.core.CameraSelector
import androidx.camera.core.CameraXConfig

class XiheApplication : Application(), CameraXConfig.Provider {
  // Pairing only uses the rear lens. Avoid retrying initialization on emulators
  // that advertise a front camera even when it is disabled in the AVD.
  override fun getCameraXConfig(): CameraXConfig =
    CameraXConfig.Builder.fromConfig(Camera2Config.defaultConfig())
      .setAvailableCamerasLimiter(CameraSelector.DEFAULT_BACK_CAMERA)
      .build()
}
