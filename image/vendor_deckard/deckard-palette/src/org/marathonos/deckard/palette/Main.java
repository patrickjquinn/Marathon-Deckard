package org.marathonos.deckard.palette;

import android.content.om.FabricatedOverlay;
import android.content.om.IOverlayManager;
import android.content.om.OverlayIdentifier;
import android.content.om.OverlayManagerTransaction;
import android.os.ServiceManager;
import android.util.TypedValue;

import java.io.BufferedReader;
import java.io.FileReader;
import java.io.IOException;

/**
 * Applies deckardd's palette (/data/deckard/palette: "system_accent1_100
 * #ff7df0d4" per line) as one fabricated overlay on android, enabled above
 * DeckardPalette in a single transaction, so apps see one configuration
 * change. An empty palette removes the overlay, giving Android's own colours
 * back. Runs under app_process as system.
 */
public final class Main {
    private static final String OWNER = "android";
    private static final String NAME = "deckard_ambience";
    private static final int MAX = 200;

    public static void main(String[] args) throws Exception {
        String path = args.length > 0 ? args[0] : "/data/deckard/palette";
        FabricatedOverlay.Builder builder = new FabricatedOverlay.Builder(OWNER, NAME, "android");
        int count = 0;
        try (BufferedReader in = new BufferedReader(new FileReader(path))) {
            for (String line; (line = in.readLine()) != null && count < MAX; ) {
                String[] f = line.trim().split("\\s+");
                if (f.length != 2 || !f[0].matches("system_[a-z0-9_]{1,60}")
                        || !f[1].matches("#[0-9a-fA-F]{8}"))
                    continue;
                builder.setResourceValue("android:color/" + f[0], TypedValue.TYPE_INT_COLOR_ARGB8,
                        (int) Long.parseLong(f[1].substring(1), 16));
                count++;
            }
        } catch (IOException e) {
            System.err.println("deckard-palette: " + e.getMessage());
            return;
        }
        IOverlayManager om = IOverlayManager.Stub.asInterface(ServiceManager.getService("overlay"));
        if (count == 0) {
            om.commit(new OverlayManagerTransaction.Builder()
                    .unregisterFabricatedOverlay(new OverlayIdentifier(OWNER, NAME))
                    .build());
            System.out.println("deckard-palette: Android's own colours");
            return;
        }
        FabricatedOverlay overlay = builder.build();
        om.commit(new OverlayManagerTransaction.Builder()
                .registerFabricatedOverlay(overlay)
                .setEnabled(overlay.getIdentifier(), true, 0)
                .build());
        System.out.println("deckard-palette: " + count + " colours applied");
    }
}
