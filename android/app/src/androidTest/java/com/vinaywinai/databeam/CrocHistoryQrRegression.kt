package com.vinaywinai.databeam

import android.app.Activity
import android.app.AlertDialog
import android.app.Instrumentation
import android.content.Intent
import android.os.Bundle
import android.widget.EditText
import org.json.JSONObject
import java.util.UUID

internal object CrocHistoryQrRegression {
    fun run(runner: Instrumentation) {
        val context=runner.targetContext
        val id=UUID.randomUUID().toString()
        val result=Bundle()
        var activity:Activity?=null
        var exit=1
        try {
            val prior=TransferService.state(context).optString("id")
            check(!TransferService.isBusy())
            activity=runner.launchMainActivity()
            runner.waitForIdleSync()
            CrocBatchReview.receipt(context,id).writeText("""{"strong":true}""")
            val monitor=runner.addMonitor(QrScannerActivity::class.java.name,Instrumentation.ActivityResult(
                Activity.RESULT_OK,Intent().putExtra(QrScannerActivity.RESULT_CODE,"updated-croc-code")
            ),true)
            try {
                runner.runOnMain {
                    activity.callMain("showCrocResume", JSONObject::class.java to JSONObject().put("id",id).put("code","original-croc-code"), String::class.java to null)
                    val dialog=activity.mainField("crocHistoryDialog") as AlertDialog
                    check(dialog.window!!.decorView.findButton("Scan QR")!!.performClick())
                }
                runner.waitForIdleSync()
                runner.runOnMain {
                    check((activity.mainField("crocHistoryInput") as EditText).text.toString()=="updated-croc-code")
                    (activity.mainField("crocHistoryDialog") as AlertDialog).dismiss()
                    activity.callMain("acceptScannedCode", String::class.java to "updated-croc-code-esm")
                    check(activity.callMain("selectedMode")=="EasySendMe")
                    activity.callMain("acceptScannedCode", String::class.java to "updated-croc-codeesm")
                    check(activity.callMain("selectedMode")=="Croc")
                    activity.callMain("acceptScannedCode", String::class.java to "updated-croc-code")
                    check(activity.callMain("selectedMode")=="Croc")
                }
            }finally{runner.removeMonitor(monitor)}
            check(TransferService.state(context).optString("id")==prior)
            result.putString("result","PASS history Scan QR filled the resume field, and the esm marker selected EasySendMe.")
            exit=0
        }catch(error:Throwable){result.putString("error",error.stackTraceToString())}
        finally{
            CrocBatchReview.clear(context,id)
            runner.runOnMainSync{activity?.finish()}
        }
        runner.finish(exit,result)
    }
}
