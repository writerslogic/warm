// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

package com.writerslogic.warm;

/**
 * What {@link Store#write} did, in the order of its lists.
 *
 * @param deleted whether each deleted id existed
 * @param chunkCounts the chunks stored for each document
 */
public record WriteResult(boolean[] deleted, int[] chunkCounts) {}
