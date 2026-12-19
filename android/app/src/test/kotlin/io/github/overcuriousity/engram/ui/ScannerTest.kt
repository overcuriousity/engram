package io.github.overcuriousity.engram.ui

import android.content.pm.PackageManager
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** A device without a usable camera pairs by link or paste, and never crashes for want of one. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ScannerTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test fun withoutACameraTheScannerIsUnavailableWhateverElseHolds() {
        for (p in Permission.entries) for (b in Bind.entries) {
            assertEquals(ScannerState.Unavailable, scannerState(hasFeature = false, permission = p, bind = b))
        }
    }

    @Test fun aCameraNotYetAllowedIsAskedFor() {
        assertEquals(ScannerState.Asking, scannerState(true, Permission.NotAsked, Bind.Pending))
    }

    @Test fun aRefusedPermissionMakesTheScannerUnavailable() {
        assertEquals(ScannerState.Unavailable, scannerState(true, Permission.Refused, Bind.Pending))
    }

    @Test fun anAllowedCameraStartsThenRunsOrFails() {
        assertEquals(ScannerState.Starting, scannerState(true, Permission.Granted, Bind.Pending))
        assertEquals(ScannerState.Live, scannerState(true, Permission.Granted, Bind.Bound))
        assertEquals(ScannerState.Unavailable, scannerState(true, Permission.Granted, Bind.Failed))
    }

    @Test fun theBackLensIsPreferredThenTheFrontThenNone() {
        assertEquals(Lens.Back, chooseLens(hasBack = true, hasFront = true))
        assertEquals(Lens.Back, chooseLens(hasBack = true, hasFront = false))
        assertEquals(Lens.Front, chooseLens(hasBack = false, hasFront = true))
        assertNull(chooseLens(hasBack = false, hasFront = false))
    }

    @Test fun theOtherRouteNamesTheServerWhenOneIsKnown() {
        assertEquals(
            "Open https://mine.example, Settings → Pair the app, in this device's browser and tap the link.",
            otherRoute("https://mine.example"),
        )
        assertEquals(
            "Open your engram, Settings → Pair the app, in this device's browser and tap the link.",
            otherRoute(null),
        )
    }

    @Test fun onADeviceWithoutACameraTheScannerSaysSoAndAsksForNothing() {
        val activity = compose.activity
        shadowOf(activity.packageManager).setSystemFeature(PackageManager.FEATURE_CAMERA_ANY, false)
        var unavailable = 0
        compose.setContent { EngramTheme { Scanner(onText = {}, onUnavailable = { unavailable++ }) } }
        compose.waitForIdle()
        assertEquals(1, unavailable)
        assertNull("asked for the camera", shadowOf(activity).lastRequestedPermission)
    }
}
