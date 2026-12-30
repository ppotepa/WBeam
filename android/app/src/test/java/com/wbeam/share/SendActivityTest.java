package com.wbeam.share;

import static org.junit.Assert.assertTrue;

import android.content.Intent;
import android.os.Bundle;
import android.os.Parcelable;

import org.junit.Test;

import java.util.ArrayList;
import java.util.Collections;

public class SendActivityTest {
    @Test
    public void aShareThatHoldsNoFileIsNothingToSendAndNoCrash() {
        assertTrue(SendActivity.shared(share(Intent.ACTION_SEND)).isEmpty());
        assertTrue(SendActivity.shared(share(Intent.ACTION_SEND_MULTIPLE)).isEmpty());
    }

    /** What another app can send: something else where the file should be. */
    @SuppressWarnings({"unchecked", "deprecation"})
    private static Intent share(String action) {
        return new Intent() {
            @Override
            public String getAction() {
                return action;
            }

            @Override
            public <T extends Parcelable> T getParcelableExtra(String name) {
                return (T) new Bundle();
            }

            @Override
            public <T extends Parcelable> ArrayList<T> getParcelableArrayListExtra(String name) {
                return (ArrayList<T>) new ArrayList<>(Collections.singletonList(new Bundle()));
            }
        };
    }
}
