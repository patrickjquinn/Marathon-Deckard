package org.marathonos.deckard.system;

import android.content.ContentResolver;
import android.content.Context;
import android.provider.Settings;
import android.util.Log;

import org.json.JSONObject;

/**
 * Marathon keeps its scene upright under an Android app and hands Android the
 * phone's orientation (rotation, 0 to 3 as Surface.ROTATION_*). Android turns
 * its display to it, as a phone's own does: an app that rotates lays itself
 * out again, and one locked to portrait is letterboxed upright.
 */
final class Rotation {
    private static final String TAG = "DeckardRotation";

    private Rotation() {}

    static void handle(JSONObject m) {
        int rotation = m.optInt("rotation", 0);
        if (rotation < 0 || rotation > 3)
            return;
        try {
            ContentResolver resolver = ((Context) Class.forName("android.app.ActivityThread")
                    .getMethod("currentApplication").invoke(null)).getContentResolver();
            Settings.System.putInt(resolver, Settings.System.ACCELEROMETER_ROTATION, 0);
            Settings.System.putInt(resolver, Settings.System.USER_ROTATION, rotation);
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "rotation " + rotation + ": " + e);
        }
    }
}
