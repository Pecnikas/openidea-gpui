package com.example.shop

import com.example.shop.v1.GetItemRequest
import com.example.shop.v1.Item
import com.example.shop.v1.ListItemsRequest
import com.example.shop.v1.ShopGrpcKt
import com.example.shop.v1.item
import io.grpc.Status
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow

/** Serves `Shop` of `shop.proto`: the icons beside the methods lead there. */
class ShopService : ShopGrpcKt.ShopCoroutineImplBase() {
    private val names = mapOf("p1" to "Pencil", "p2" to "Paper")

    override suspend fun getItem(request: GetItemRequest): Item {
        val found = names[request.id] ?: throw Status.NOT_FOUND.withDescription("No item ${request.id}").asException()
        return item { id = request.id; name = found }
    }

    override fun listItems(request: ListItemsRequest): Flow<Item> = flow {
        for ((key, value) in names) emit(item { id = key; name = value })
    }
}
