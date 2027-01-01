package com.example.shop

import com.example.shop.v1.ShopGrpcKt
import com.example.shop.v1.getItemRequest
import com.example.shop.v1.listItemsRequest
import io.grpc.ManagedChannelBuilder
import io.grpc.ServerBuilder
import io.grpc.ServerCall
import io.grpc.ServerCallHandler
import io.grpc.ServerInterceptor
import io.grpc.Metadata
import kotlinx.coroutines.runBlocking

/** Prints the calls that come in. */
class Log : ServerInterceptor {
    override fun <A, B> interceptCall(call: ServerCall<A, B>, headers: Metadata, next: ServerCallHandler<A, B>): ServerCall.Listener<A> {
        println("call: ${call.methodDescriptor.fullMethodName}")
        return next.startCall(call, headers)
    }
}

fun main() = runBlocking {
    val server = ServerBuilder.forPort(0).addService(ShopService()).intercept(Log()).build().start()
    val channel = ManagedChannelBuilder.forAddress("localhost", server.port).usePlaintext().build()
    val shop = ShopGrpcKt.ShopCoroutineStub(channel)
    println(shop.getItem(getItemRequest { id = "p1" }).name)
    shop.listItems(listItemsRequest {}).collect { println(it.name) }
    channel.shutdown()
    server.shutdown()
    Unit
}
