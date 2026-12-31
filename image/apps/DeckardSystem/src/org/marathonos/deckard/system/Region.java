package org.marathonos.deckard.system;

import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.provider.Settings;
import android.util.Log;

import org.json.JSONObject;

import java.util.Locale;

/**
 * Marathon's language, country and clock (locale, a BCP 47 tag; hours, "12",
 * "24" or "" for the locale's own) become Android's, and running apps follow
 * at once. Each is applied when Marathon's changes, so one picked in
 * Android's own Settings stays until then.
 */
final class Region {
    private static final String TAG = "DeckardRegion";
    private static final String TIME_12_24 = "time_12_24";

    private Region() {}

    static void handle(JSONObject m) {
        String locale = m.optString("locale");
        String hours = m.optString("hours");
        try {
            Context context = (Context) Class.forName("android.app.ActivityThread")
                    .getMethod("currentApplication").invoke(null);
            SharedPreferences applied = context.createDeviceProtectedStorageContext()
                    .getSharedPreferences("region", Context.MODE_PRIVATE);
            if (!locale.isEmpty() && !locale.equals(applied.getString("locale", null))) {
                Class.forName("com.android.internal.app.LocalePicker")
                        .getMethod("updateLocale", Locale.class)
                        .invoke(null, Locale.forLanguageTag(locale));
                applied.edit().putString("locale", locale).apply();
                Log.i(TAG, "locale " + locale);
            }
            if (!hours.equals(applied.getString("hours", null))) {
                ContentResolver resolver = context.getContentResolver();
                Settings.System.putString(resolver, TIME_12_24, hours.isEmpty() ? null : hours);
                Intent changed = new Intent(Intent.ACTION_TIME_CHANGED)
                        .addFlags(Intent.FLAG_RECEIVER_FOREGROUND);
                if (!hours.isEmpty())
                    changed.putExtra("android.intent.extra.TIME_PREF_24_HOUR_FORMAT", "24".equals(hours) ? 1 : 0);
                context.sendBroadcast(changed);
                applied.edit().putString("hours", hours).apply();
                Log.i(TAG, "clock " + (hours.isEmpty() ? "as the locale" : hours + " hours"));
            }
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "region " + locale + ": " + e);
        }
    }
}
