package com.bomcad.android;

import android.os.Bundle;
import android.webkit.ServiceWorkerController;
import android.webkit.ServiceWorkerWebSettings;
import android.webkit.WebSettings;
import android.webkit.WebView;
import com.getcapacitor.BridgeActivity;

/**
 * Bomcad Android Capacitor entry point.
 *
 * Explicitly enables persistent DOM storage, IndexedDB, and Service Worker caching so
 * `web/app/`'s offline field queue (mowing visits, photo receipts, warehouse scans)
 * survives app backgrounding, restarts, and airplane mode.
 */
public class MainActivity extends BridgeActivity {
    @Override
    public void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        configureOfflineWebView();
    }

    @Override
    public void onStart() {
        super.onStart();
        configureOfflineWebView();
    }

    private void configureOfflineWebView() {
        if (getBridge() == null) {
            return;
        }
        WebView webView = getBridge().getWebView();
        if (webView == null) {
            return;
        }

        WebSettings settings = webView.getSettings();
        // Guarantee persistent IndexedDB, localStorage, and Service Worker cache across restarts.
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setCacheMode(WebSettings.LOAD_DEFAULT);
        settings.setAllowFileAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE);

        try {
            ServiceWorkerController swController = ServiceWorkerController.getInstance();
            ServiceWorkerWebSettings swSettings = swController.getServiceWorkerWebSettings();
            swSettings.setCacheMode(WebSettings.LOAD_DEFAULT);
            swSettings.setAllowContentAccess(true);
            swSettings.setAllowFileAccess(false);
        } catch (Throwable ignored) {
            // Older Android WebView implementations fall back cleanly to default SW settings.
        }
    }
}
