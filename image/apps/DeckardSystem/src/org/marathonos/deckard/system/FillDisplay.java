package org.marathonos.deckard.system;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Point;
import android.hardware.display.DisplayManager;
import android.net.Uri;
import android.os.IBinder;
import android.util.Log;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;

/**
 * Lays apps out on the whole display. Marathon gives some phones' Android a
 * display about as wide as it is tall, where an app locked to portrait was
 * letterboxed to a strip. Android 16 lifts orientation locks on large screens
 * only, and apps may opt out of that (TikTok does); this per-app override
 * applies on any display and wins over the opt-out. Games keep their
 * orientation. On a tall display every app keeps its own: Android's display
 * turns with the phone there (Rotation) for apps that turn, and stays upright
 * for one locked to portrait, as on any phone. A letterboxed app's video
 * layer is composited by SurfaceFlinger, which cannot draw it.
 */
final class FillDisplay {
    private static final String TAG = "DeckardFillDisplay";
    private static final int DISPLAY = 0;
    private static final int USER = 0;
    private static final long OVERRIDE_ANY_ORIENTATION_TO_USER = 310816437L;
    private static final int FIXED_TO_USER_ROTATION_DISABLED = 1;

    private FillDisplay() {}

    static void start(Context c) {
        boolean tall = isTall(c);
        try {
            Object wm = service("window", "android.view.IWindowManager$Stub");
            wm.getClass().getMethod("setIgnoreOrientationRequest", int.class, boolean.class)
                    .invoke(wm, DISPLAY, !tall);
            // Fixed to the user rotation, the display would ignore what an
            // app asks for; with it off, the user rotation applies only to
            // apps that turn.
            if (tall)
                wm.getClass().getMethod("setFixedToUserRotation", int.class, int.class)
                        .invoke(wm, DISPLAY, FIXED_TO_USER_ROTATION_DISABLED);
        } catch (Throwable t) {
            Log.w(TAG, "display keeps its orientation handling", t);
        }
        IntentFilter added = new IntentFilter(Intent.ACTION_PACKAGE_ADDED);
        added.addDataScheme("package");
        c.registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                Uri data = intent.getData();
                if (data != null && !tall) fill(context, data.getSchemeSpecificPart());
            }
        }, added, Context.RECEIVER_EXPORTED);
        Intent launcher = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        Set<String> apps = new HashSet<>();
        for (ResolveInfo r : c.getPackageManager().queryIntentActivities(launcher, 0))
            apps.add(r.activityInfo.packageName);
        for (String pkg : apps) {
            if (tall) unfill(pkg);
            else fill(c, pkg);
        }
    }

    /** At least half as long again as it is wide, as a phone's is. */
    private static boolean isTall(Context c) {
        Point size = new Point();
        c.getSystemService(DisplayManager.class).getDisplay(DISPLAY).getRealSize(size);
        int shorter = Math.min(size.x, size.y), longer = Math.max(size.x, size.y);
        return shorter > 0 && longer * 2 >= shorter * 3;
    }

    /** Drops the override an earlier boot put on a display that was not tall. */
    private static void unfill(String pkg) {
        try {
            Object compat = service("platform_compat", "com.android.internal.compat.IPlatformCompat$Stub");
            Set<Long> changes = new HashSet<>();
            changes.add(OVERRIDE_ANY_ORIENTATION_TO_USER);
            Class<?> config = Class.forName("com.android.internal.compat.CompatibilityOverridesToRemoveConfig");
            Object o = config.getConstructor(Set.class).newInstance(changes);
            compat.getClass().getMethod("removeOverridesOnReleaseBuilds", config, String.class)
                    .invoke(compat, o, pkg);
        } catch (Throwable t) {
            Log.w(TAG, pkg + " keeps its override", t);
        }
    }

    private static void fill(Context c, String pkg) {
        try {
            ApplicationInfo app = c.getPackageManager().getApplicationInfo(pkg, 0);
            if (app.category == ApplicationInfo.CATEGORY_GAME) return;
            Object compat = service("platform_compat", "com.android.internal.compat.IPlatformCompat$Stub");
            boolean on = (boolean) compat.getClass()
                    .getMethod("isChangeEnabledByPackageName", long.class, String.class, int.class)
                    .invoke(compat, OVERRIDE_ANY_ORIENTATION_TO_USER, pkg, USER);
            if (on) return;
            Class<?> builder = Class.forName("android.app.compat.PackageOverride$Builder");
            Object b = builder.getConstructor().newInstance();
            builder.getMethod("setEnabled", boolean.class).invoke(b, true);
            Map<Long, Object> overrides = new HashMap<>();
            overrides.put(OVERRIDE_ANY_ORIENTATION_TO_USER, builder.getMethod("build").invoke(b));
            Class<?> config = Class.forName("com.android.internal.compat.CompatibilityOverrideConfig");
            Object o = config.getConstructor(Map.class).newInstance(overrides);
            compat.getClass().getMethod("putOverridesOnReleaseBuilds", config, String.class)
                    .invoke(compat, o, pkg);
            Log.i(TAG, pkg + " fills the display");
        } catch (PackageManager.NameNotFoundException e) {
            // Removed again before the broadcast arrived.
        } catch (Throwable t) {
            Log.w(TAG, pkg + " keeps its orientation", t);
        }
    }

    private static Object service(String name, String stub) throws Exception {
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                .getMethod("getService", String.class).invoke(null, name);
        return Class.forName(stub).getMethod("asInterface", IBinder.class).invoke(null, binder);
    }
}
