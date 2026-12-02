package org.marathonos.deckard.home;

import android.app.Activity;

/**
 * On top while Marathon's switcher shows the app last in front. Translucent,
 * so that app pauses but stays visible: it stops playing and keeps its
 * window, and opening it again resumes it without a restart.
 */
public final class SwitcherActivity extends Activity {
    @Override
    public void onBackPressed() {
    }
}
